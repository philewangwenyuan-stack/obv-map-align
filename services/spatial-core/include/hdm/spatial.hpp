#pragma once
#include <array>
#include <bit>
#include <cmath>
#include <cstdint>
#include <fstream>
#include <sstream>
#include <stdexcept>
#include <string>
#include <vector>

namespace hdm {
using Tile = std::array<int,3>;
using Vec = std::array<double,3>;
using Point = std::array<float,4>;
struct Box {
    Vec low, high;
    bool contains(const Point& p) const {
        for(int i=0;i<3;i++) if(p[i]<low[i] || p[i]>=high[i]) return false;
        return true;
    }
};
inline void require(bool ok) {
    if(!ok) throw std::invalid_argument("invalid PCD or spatial parameter");
}
inline int cell(double x, double edge) {
    require(std::isfinite(x) && std::abs(x)<=1e7 && edge>=0.01 && edge<=1024);
    return static_cast<int>(std::floor(x/edge));
}
inline Tile tile(const Point& p,double edge) {
    return {cell(p[0],edge),cell(p[1],edge),cell(p[2],edge)};
}
// The caller uses power-of-two grids so tile and voxel boundaries coincide.
inline unsigned voxel(const Point& p, const Tile& t, int edge, int n) {
    unsigned id=0;
    for(int i=0;i<3;i++) {
        int j=cell(p[i],double(edge)/n)-n*t[i];
        require(j>=0 && j<n);
        id=id*n+j;
    }
    return id;
}
inline std::vector<std::string> fields(const std::string& s) {
    std::istringstream in(s);
    std::vector<std::string> v;
    for(std::string x;in>>x;) v.push_back(x);
    return v;
}
class Pcd {
    std::ifstream in;
    bool binary=false;
    std::array<int,4> order={-1,-1,-1,-1};
    int stride=0;
    std::string line() {
        char buf[4096];
        require(bool(in.getline(buf,sizeof buf)));
        return buf;
    }
public:
    bool intensity=false;
    uint64_t count=0;
    explicit Pcd(const std::string& path):in(path,std::ios::binary) {
        static_assert(std::endian::native==std::endian::little && sizeof(Point)==16);
        uint64_t width=0,height=1;
        int sizes=0,types=0,counts=0;
        for(int l=0;;l++) {
            require(l<128);
            auto v=fields(line());
            if(v.empty()||v[0][0]=='#') continue;
            require(v.size()>1);
            auto k=v.front(); v.erase(v.begin());
            if(k=="FIELDS") {
                require(!stride && (v.size()==3 || v.size()==4));
                for(auto& name:v) {
                    int idx=name=="x"?0:name=="y"?1:name=="z"?2:name=="intensity"?3:-1;
                    require(idx>=0 && order[idx]<0);
                    order[idx]=stride++;
                }
            } else if(k=="SIZE" || k=="TYPE" || k=="COUNT") {
                for(auto& x:v) require(x==(k=="SIZE"?"4":k=="TYPE"?"F":"1"));
                (k=="SIZE"?sizes:k=="TYPE"?types:counts)=v.size();
            } else if(k=="WIDTH" || k=="HEIGHT" || k=="POINTS") {
                require(v.size()==1 && v[0].size()<=10 && v[0].find_first_not_of("0123456789")==std::string::npos);
                auto a=std::stoull(v[0]);
                require(a && a<=100000000);
                (k=="WIDTH"?width:k=="HEIGHT"?height:count)=a;
            } else if(k=="DATA") {
                require(v.size()==1 && (v[0]=="ascii" || v[0]=="binary"));
                binary=v[0]=="binary";
                break;
            }
        }
        require(count && width*height==count && stride==sizes && types==stride && (!counts||counts==stride));
        require(order[0]>=0 && order[1]>=0 && order[2]>=0);
        intensity=stride==4;
    }
    template<class Sink> void stream(Sink emit) {
        Point raw{},p{};
        for(uint64_t i=0;i<count;i++) {
            if(binary) require(bool(in.read(reinterpret_cast<char*>(raw.data()),4*stride)));
            else {
                std::istringstream s(line());
                for(int j=0;j<stride;j++) require(bool(s>>raw[j]));
                require((s>>std::ws).eof());
            }
            for(int j=0;j<stride;j++) {
                p[j]=raw[order[j]];
                require(std::isfinite(p[j]));
                if(j<3) require(std::abs(p[j])<1e7);
            }
            emit(p);
        }
        if(!binary) in>>std::ws;
        require(in.peek()==EOF && !in.bad());
    }
};
}
