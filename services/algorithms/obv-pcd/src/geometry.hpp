#pragma once
#include <draco/compression/decode.h>
#include <Eigen/Geometry>
#include <nlohmann/json.hpp>
#include <zlib.h>
#include <bit>
#include <cstring>
#include <functional>
#include <unordered_set>
#include <filesystem>
#include <fstream>
#include <iostream>
#include <chrono>
#include <memory>
using namespace std;
using J = nlohmann::json;
using V = Eigen::Vector3d;
using M = Eigen::Matrix4d;
using View = string_view;
static_assert(endian::native == endian::little && sizeof(float)==4);
constexpr size_t MB = 1024*1024;
inline void check(bool v, const char* why) { if (!v) throw runtime_error(why); }
inline View part(View s, size_t start, size_t n) {
    check(start<=s.size() && n<=s.size()-start,"Truncated model data");
    return s.substr(start,n);
}
template<class T=uint32_t> T readAt(View s,size_t i) {
    T v;
    memcpy(&v,part(s,i,sizeof v).data(),sizeof v);
    return v;
}
inline string unpack(string s) {
    if (!s.starts_with("\x1f\x8b")) return s;
    z_stream z{};
    z.next_in=(Bytef*)s.data();
    z.avail_in=s.size();
    check(inflateInit2(&z,31)==Z_OK,"gzip init failed");
    struct Cleanup { z_stream* z; ~Cleanup(){inflateEnd(z);} } guard{&z};
    string out;
    for (;;) {
        char buf[32768];
        z.next_out=(Bytef*)buf;
        z.avail_out=sizeof buf;
        int rc=inflate(&z,Z_NO_FLUSH);
        check(out.size()<96*MB,"Tile too large");
        out.append(buf,sizeof buf-z.avail_out);
        if(rc==Z_STREAM_END) return out;
        check(rc==Z_OK,"Invalid gzip");
    }
}
inline V vector3(const J& a) {
    check(a.size()==3,"Invalid vector");
    return V(a.at(0).get<double>(),a.at(1).get<double>(),a.at(2).get<double>());
}
inline M transform(const J& node, const string& key) {
    M m=M::Identity();
    if(node.contains(key)) {
        const auto& a=node.at(key);
        check(a.size()==16,"Invalid matrix");
        for(int i=0;i<16;i++) m.data()[i]=a.at(i);
        check(m.row(3).isApprox(Eigen::RowVector4d(0,0,0,1)),"Expected affine transform");
    } else if(key=="matrix") {
        if(node.contains("translation")) m.block<3,1>(0,3)=vector3(node.at("translation"));
        if(node.contains("rotation")) {
            const auto& a=node.at("rotation");
            Eigen::Quaterniond q(a.at(3),a.at(0),a.at(1),a.at(2));
            check(q.norm()>1e-9,"Invalid quaternion");
            m.block<3,3>(0,0)=q.normalized().toRotationMatrix();
        }
        if(node.contains("scale")) m.block<3,3>(0,0)*=vector3(node.at("scale")).asDiagonal();
    }
    return m;
}
struct Cell {
    int x,y,z;
    bool operator==(const Cell&) const = default;
    struct Hash {
        size_t operator()(Cell v) const {
            return size_t(v.x)*73856093 ^ size_t(v.y)*19349663 ^ size_t(v.z)*83492791;
        }
    };
};
struct Cloud {
    double step;
    uint64_t budget=200000000;
    unordered_set<Cell,Cell::Hash> seen;
    string xyz;
    explicit Cloud(double s): step(s) {
        check(s>=0.005 && s<=1,"resolution_m must be 0.005 to 1");
    }
    void add(const V& p) {
        auto key=[&](double x){ return int(nearbyint(x/step)); };
        if(!seen.insert({key(p.x()),key(p.y()),key(p.z())}).second) return;
        check(seen.size()<=6000000,"Point limit exceeded; increase resolution_m");
        float f[]={float(p.x()),float(p.y()),float(p.z())};
        xyz.append((char*)f,sizeof f);
    }
    void triangle(const V& a,const V& b,const V& c) {
        V u=b-a,v=c-a,n=u.cross(v);
        Eigen::Index k;
        if(n.cwiseAbs().maxCoeff(&k)<1e-14) return;
        int i=k==0?1:0,j=k==2?1:2;
        double det=u[i]*v[j]-u[j]*v[i];
        auto lo=[&](int d){return int(ceil(min({a[d],b[d],c[d]})/step-1e-8));};
        auto hi=[&](int d){return int(floor(max({a[d],b[d],c[d]})/step+1e-8));};
        int x0=lo(i),x1=hi(i),y0=lo(j),y1=hi(j);
        uint64_t work=uint64_t(x1-x0+1)*(y1-y0+1);
        check(work<=budget,"Sampling budget exceeded");
        budget-=work;
        for(int x=x0;x<=x1;x++) for(int y=y0;y<=y1;y++) {
            double dx=x*step-a[i],dy=y*step-a[j];
            double s=(dx*v[j]-dy*v[i])/det,r=(dy*u[i]-dx*u[j])/det;
            if(s>=-1e-8 && r>=-1e-8 && s+r<=1+1e-8) add(a+s*u+r*v);
        }
    }
    string pcd() const {
        auto n=to_string(seen.size());
        return "# .PCD v0.7\nVERSION 0.7\nFIELDS x y z\nSIZE 4 4 4\nTYPE F F F\nCOUNT 1 1 1\nWIDTH "+n+
               "\nHEIGHT 1\nVIEWPOINT 0 0 0 1 0 0 0\nPOINTS "+n+"\nDATA binary\n"+xyz;
    }
};

struct Converter {
    Cloud cloud;
    function<string(const string&)> get;
    int nodes=0, resources=0, instances=0, bfaces=0, ifaces=0;
    size_t bytes=0;
    chrono::steady_clock::time_point deadline=chrono::steady_clock::now()+chrono::seconds(105);
    Converter(double step, function<string(const string&)> read):cloud(step),get(move(read)){}
    void tick(int depth) {
        check(depth<=48 && ++nodes<=100000,"Excessive graph depth or node count");
        check(chrono::steady_clock::now()<deadline,"Conversion timed out");
    }
    void mesh(const J& g, View bin, const J& primitive, const vector<M>& poses, const M& local, bool instanced) {
        check(primitive.value("mode",4)==4 && !primitive.contains("targets"),"Expected static triangle mesh");
        const auto& ext=primitive.at("extensions").at("KHR_draco_mesh_compression");
        const auto& view=g.at("bufferViews").at(ext.at("bufferView").get<size_t>());
        check(view.value("buffer",0)==0,"External GLB buffers unsupported");
        View data=part(bin,view.value("byteOffset",0u),view.at("byteLength"));
        draco::DecoderBuffer buf;
        buf.Init(data.data(),data.size());
        draco::Decoder decoder;
        auto decoded=decoder.DecodeMeshFromBuffer(&buf);
        check(decoded.ok(),"Invalid Draco mesh");
        auto& d=*decoded.value();
        auto attr=d.GetAttributeByUniqueId(ext.at("attributes").at("POSITION").get<uint32_t>());
        check(attr && attr->num_components()==3,"Missing Draco POSITION");
        size_t count=poses.size()*size_t(d.num_faces());
        check(count+bfaces+ifaces<=5000000 && size_t(d.num_points())*poses.size()<=15000000,"Mesh limit exceeded");
        (instanced?ifaces:bfaces)+=count;
        vector<V> vertices(d.num_points());
        for(const auto& pose:poses) {
            M m=pose*local;
            for(uint32_t i=0;i<d.num_points();i++) {
                float p[3];
                check(attr->ConvertValue<float,3>(attr->mapped_index(draco::PointIndex(i)),p),"Invalid vertex");
                V v=(m*Eigen::Vector4d(p[0],p[1],p[2],1)).head<3>();
                check(v.allFinite() && v.cwiseAbs().maxCoeff()<1e6,"Invalid local coordinates");
                vertices[i]=v;
            }
            for(uint32_t i=0;i<d.num_faces();i++) {
                auto& f=d.face(draco::FaceIndex(i));
                cloud.triangle(vertices.at(f[0].value()),vertices.at(f[1].value()),vertices.at(f[2].value()));
            }
        }
    }
    void tile(View s, M parent) {
        bool inst=s.starts_with("i3dm");
        check((inst || s.starts_with("b3dm")) && readAt(s,4)==1 && readAt(s,8)==s.size(),"Invalid tile header");
        check(!inst || readAt(s,28)==1,"Expected embedded i3dm GLB");
        size_t offset=inst?32:28;
        auto take=[&](size_t len){auto v=part(s,offset,len);offset+=len;return v;};
        auto ft=J::parse(take(readAt(s,12)));
        View data=take(readAt(s,16));
        take(readAt(s,20)); take(readAt(s,24));
        if(ft.contains("RTC_CENTER")) parent.block<3,1>(0,3)+=parent.block<3,3>(0,0)*vector3(ft.at("RTC_CENTER"));
        vector<M> poses;
        if(!inst) poses.push_back(parent);
        else {
            int n=ft.at("INSTANCES_LENGTH");
            check(n>0 && n<=100000 && !ft.value("EAST_NORTH_UP",false) && !ft.contains("NORMAL_UP_OCT32P") &&
                  !ft.contains("NORMAL_RIGHT_OCT32P") && ft.contains("NORMAL_UP")==ft.contains("NORMAL_RIGHT"),"Unsupported instance encoding");
            instances+=n;
            for(int i=0;i<n;i++) {
                auto vec=[&](const char* name)->V {
                    const auto& a=ft.at(name);
                    check(a.value("componentType","FLOAT")=="FLOAT","Expected float instance attribute");
                    size_t p=a.at("byteOffset").get<uint32_t>()+12ull*i;
                    return {readAt<float>(data,p),readAt<float>(data,p+4),readAt<float>(data,p+8)};
                };
                V r=V::UnitX(),u=V::UnitY(),scale=V::Ones();
                if(ft.contains("NORMAL_RIGHT")) {
                    r=vec("NORMAL_RIGHT").normalized(); u=vec("NORMAL_UP").normalized();
                    check(r.cross(u).norm()>0.999,"Invalid instance basis");
                }
                if(ft.contains("SCALE_NON_UNIFORM")) scale=vec("SCALE_NON_UNIFORM");
                if(ft.contains("SCALE")) scale*=readAt<float>(data,ft.at("SCALE").at("byteOffset").get<uint32_t>()+4ull*i);
                M m=M::Identity();
                m.block<3,1>(0,0)=r*scale.x(); m.block<3,1>(0,1)=u*scale.y();
                m.block<3,1>(0,2)=r.cross(u)*scale.z(); m.block<3,1>(0,3)=vec("POSITION");
                poses.push_back(parent*m);
            }
        }
        auto glb=s.substr(offset);
        size_t len=readAt(glb,8);
        check(glb.starts_with("glTF") && readAt(glb,4)==2 && readAt(glb,16)==0x4e4f534a,"Invalid GLB");
        glb=part(glb,0,len);
        size_t size=readAt(glb,12);
        auto g=J::parse(part(glb,20,size));
        check(readAt(glb,24+size)==0x004e4942,"Missing BIN");
        View bin=part(glb,28+size,readAt(glb,20+size));
        auto visit=[&](auto&& self,size_t id,M m,int depth)->void {
            tick(depth);
            const auto& node=g.at("nodes").at(id);
            check(!node.contains("skin"),"Skinned mesh unsupported");
            m=m*transform(node,"matrix");
            if(node.contains("mesh"))
                for(const auto& p:g.at("meshes").at(node.at("mesh").get<size_t>()).at("primitives"))
                    mesh(g,bin,p,poses,m,inst);
            if(node.contains("children")) for(const auto& c:node.at("children")) self(self,c,m,depth+1);
        };
        for(auto& id:g.at("scenes").at(g.value("scene",0u)).at("nodes")) visit(visit,id,M::Identity(),0);
    }
    void resource(string path,M m,int depth) {
        tick(depth);
        check(++resources<=2048 && path.size()<=2048,"Too many resources");
        string s=unpack(get(path));
        bytes+=s.size();
        check(bytes<=512*MB,"Decompressed model too large");
        if(!path.ends_with(".json")) { tile(s,m); return; }
        auto j=J::parse(s);
        check(j.at("asset").value("gltfUpAxis","Z")=="Z","Expected OBV Z-up model");
        auto walk=[&](auto&& self,const J& node,M pose,string refine,int level)->void {
            tick(level);
            if(level!=0) pose=pose*transform(node,"transform"); // omit geographic manifest root only
            refine=node.value("refine",refine);
            check(refine=="ADD" || refine=="REPLACE","Invalid refine");
            bool children=node.contains("children") && !node.at("children").empty();
            if(node.contains("content") && (!children || refine=="ADD")) {
                const auto& c=node.at("content");
                string uri=c.contains("uri")?c.at("uri"):c.at("url");
                check(!uri.empty() && uri.find_first_of(":\\?#")==string::npos && uri[0]!='/',"Invalid relative URI");
                auto name=(filesystem::path(path).parent_path()/uri).lexically_normal().generic_string();
                check(!name.starts_with("../") && name!=".." && name.find('\0')==string::npos,"Invalid model path");
                resource(name,pose,level+1);
            }
            check(!node.contains("contents") && (children || node.contains("content")),"Missing tile content");
            if(children) for(const auto& child:node.at("children")) self(self,child,pose,refine,level+1);
        };
        walk(walk,j.at("root"),m,"REPLACE",depth);
    }
    void run() {
        resource("manifest.json",M::Identity(),0);
        check(!cloud.seen.empty(),"No samples at requested resolution");
    }
};
