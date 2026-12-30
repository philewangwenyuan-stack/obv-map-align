#include <hdm/index.hpp>
#include <sqlite3.h>
#include <map>
#include <iostream>
#include <iomanip>
#include <cstring>
#include <filesystem>

namespace hdm {
namespace {
void check(int rc) {
    if(rc==SQLITE_FULL) throw std::length_error("index capacity");
    if(rc!=SQLITE_OK) throw std::runtime_error(sqlite3_errstr(rc));
}
struct Db {
    sqlite3* ptr=nullptr;
    explicit Db(const char* path,bool create) {
        check(sqlite3_open_v2(path,&ptr,create?SQLITE_OPEN_READWRITE|SQLITE_OPEN_CREATE:SQLITE_OPEN_READONLY,nullptr));
        sql("PRAGMA cache_size=-32768; PRAGMA temp_store=FILE; PRAGMA trusted_schema=OFF;");
    }
    void sql(const char* s) { check(sqlite3_exec(ptr,s,nullptr,nullptr,nullptr)); }
    ~Db(){ sqlite3_close(ptr); }
};
struct Stmt {
    sqlite3_stmt* st=nullptr;
    Stmt(Db& db,const char* sql){check(sqlite3_prepare_v2(db.ptr,sql,-1,&st,nullptr));}
    ~Stmt(){sqlite3_finalize(st);}
    void bind(int i,int n){check(sqlite3_bind_int(st,i,n));}
    void bind(int i,Tile t){for(auto x:t) bind(i++,x);}
    int num(int n){return sqlite3_column_int(st,n);}
    bool next(){
        int rc=sqlite3_step(st);
        if(rc==SQLITE_ROW) return true;
        if(rc!=SQLITE_DONE) check(rc);
        check(sqlite3_reset(st));
        return false;
    }
    template<class F> void points(F emit) {
        int bytes=sqlite3_column_bytes(st,0);
        auto data=static_cast<const char*>(sqlite3_column_blob(st,0));
        require(data && bytes>0 && bytes%sizeof(Point)==0);
        for(int i=0;i<bytes;i+=sizeof(Point)){
            Point p;
            std::memcpy(&p,data+i,sizeof p);
            emit(p);
        }
    }
};
using Batch=std::vector<Point>;
}
void build(const char* input,const char* cache,int edge) {
    require(edge>=4 && edge<=64 && (edge & (edge-1))==0);
    require(!std::filesystem::exists(cache));
    Pcd cloud(input);
    Db db(cache,true);
    // Only a completed, closed database is atomically promoted by the caller.
    db.sql("PRAGMA journal_mode=OFF; PRAGMA synchronous=OFF; PRAGMA max_page_count=1048576;"
           "BEGIN; CREATE TABLE info(points, intensity, edge);"
           "CREATE TABLE blocks(l,x,y,z,n,b); CREATE INDEX lookup ON blocks(l,x,y,z);");
    Stmt info(db,"INSERT INTO info VALUES(?,?,?)");
    info.bind(1,int(cloud.count)); info.bind(2,cloud.intensity); info.bind(3,edge); info.next();
    Stmt insert(db,"INSERT INTO blocks VALUES(?,?,?,?,?,?)");
    auto flush=[&](int l,Tile t,Batch& b){
        if(b.empty()) return;
        insert.bind(1,l); insert.bind(2,t); insert.bind(5,b.size());
        check(sqlite3_bind_blob(insert.st,6,b.data(),int(b.size()*sizeof(Point)),SQLITE_TRANSIENT));
        insert.next();
        b.clear();
    };
    std::map<Tile,Batch> pending;
    size_t buffered=0;
    auto drain=[&](){
        for(auto& [t,b]:pending) flush(0,t,b);
        pending.clear(); buffered=0;
    };
    cloud.stream([&](Point p){
        auto t=tile(p,edge);
        auto& b=pending[t];
        b.push_back(p);
        ++buffered;
        if(b.size()==4096) flush(0,t,b);
        if(buffered>=1000000 || pending.size()>=16384) drain();
    });
    drain();
    db.sql("CREATE TEMP TABLE tiles AS SELECT DISTINCT x,y,z FROM blocks WHERE l=0");
    Stmt tiles(db,"SELECT x,y,z FROM tiles");
    Stmt read(db,"SELECT b FROM blocks WHERE l=0 AND x=? AND y=? AND z=? ORDER BY rowid");
    // One original point per voxel, deterministic even across chunk boundaries.
    std::vector<unsigned> seen(262144+32768+4096);
    unsigned epoch=0;
    while(tiles.next()){
        Tile t={tiles.num(0),tiles.num(1),tiles.num(2)};
        if(++epoch>500000) throw std::length_error("tile limit");
        read.bind(1,t);
        std::array<Batch,3> levels;
        while(read.next()) read.points([&](Point p){
            for(int l=0;l<3;l++){
                unsigned off=l==0?0:l==1?262144:294912;
                unsigned id=off+voxel(p,t,edge,64>>l);
                if(seen[id]==epoch) break;
                seen[id]=epoch;
                levels[l].push_back(p);
                if(levels[l].size()==4096) flush(l+1,t,levels[l]);
            }
        });
        for(int l=0;l<3;l++) flush(l+1,t,levels[l]);
    }
    db.sql("COMMIT");
}
void query(const char* cache,int level,const Box& roi,const std::filesystem::path& dir) {
    require(level>=0 && level<=3);
    for(int i=0;i<3;i++) require(roi.low[i]<roi.high[i]);
    Db db(cache,false);
    Stmt meta(db,"SELECT points,intensity,edge FROM info");
    require(meta.next());
    int total=meta.num(0), intensity=meta.num(1),edge=meta.num(2);
    require(edge>=4 && edge<=64 && total>0 && (intensity==0 || intensity==1));
    std::ofstream output(dir/"cloud.pcd",std::ios::binary), manifest(dir/"tiles.csv"), report(dir/"stats.json");
    for(auto f:{&output,&manifest,&report}) f->exceptions(std::ios::badbit|std::ios::failbit);
    auto header=[&](int n){
        output.seekp(0);
        output<<"VERSION .7\nFIELDS x y z"<<(intensity?" intensity":"")
              <<"\nSIZE 4 4 4"<<(intensity?" 4":"")<<"\nTYPE F F F"<<(intensity?" F":"")
              <<"\nCOUNT 1 1 1"<<(intensity?" 1":"")<<"\nWIDTH "<<std::setw(10)<<n
              <<"\nHEIGHT 1\nVIEWPOINT 0 0 0 1 0 0 0\nPOINTS "<<std::setw(10)<<n<<"\nDATA binary\n";
    };
    header(0);
    manifest<<"tile_x,tile_y,tile_z,level,first_point,count\n";
    Stmt scan(db,"SELECT b,x,y,z FROM blocks WHERE l=? AND x BETWEEN ? AND ? AND y BETWEEN ? AND ? AND z BETWEEN ? AND ? ORDER BY x,y,z,rowid");
    scan.bind(1,level);
    for(int i=0;i<3;i++){
        scan.bind(2+2*i,cell(roi.low[i],edge));
        scan.bind(3+2*i,cell(roi.high[i],edge));
    }
    int n=0,first=0,nt=0;
    Tile last{};
    auto record=[&](){
        if(first==n) return;
        manifest<<last[0]<<','<<last[1]<<','<<last[2]<<','<<level<<','<<first<<','<<n-first<<'\n';
        first=n; ++nt;
    };
    while(scan.next()){
        Tile t={scan.num(1),scan.num(2),scan.num(3)};
        if(t!=last){record();last=t;}
        scan.points([&](const Point& p){
            if(!roi.contains(p)) return;
            output.write(reinterpret_cast<const char*>(p.data()),12+4*intensity);
            ++n;
        });
    }
    record();header(n);
    report<<"{\"input_points\":"<<total<<",\"output_points\":"<<n<<",\"tiles\":"<<nt
          <<",\"tile_m\":"<<edge<<",\"lod\":"<<level<<",\"voxel_m\":"<<(level?edge/double(64>>(level-1)):0)
          <<",\"intensity\":"<<(intensity?"true":"false")<<"}";
    output.close();manifest.close();report.close();
}
}
