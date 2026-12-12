#pragma once
#include <Eigen/Geometry>
#include <Eigen/Eigenvalues>
#include <opencv2/imgproc.hpp>
#include <jsoncpp/json/json.h>
#include <omp.h>
#include <fstream>
#include <iostream>
#include <unordered_map>
#include <numeric>
#include <algorithm>
#include <array>
#include <cmath>
#include <cstring>
#include <sstream>

using namespace std;
using V=Eigen::Vector3d;
using M=Eigen::Matrix3d;
using Points=vector<V>;
using J=Json::Value;
constexpr double rad=3.141592653589793/180;
void require(bool ok,const char* why){if(!ok)throw runtime_error(why);}
struct Cloud {
    Points p;
    vector<float> intensity;
    bool has_i=false;
    explicit Cloud(string path){
        ifstream f(path,ios::binary);
        vector<string> fields,types;
        vector<int> sizes,counts;
        int n=0,w=0,h=0;
        string line,format;
        while(getline(f,line)){
            require(f.tellg()<65536,"Invalid PCD header");
            istringstream s(line);
            string key,x;
            s>>key;
            if(key=="FIELDS")while(s>>x)fields.push_back(x);
            if(key=="TYPE")while(s>>x)types.push_back(x);
            if(key=="SIZE"||key=="COUNT"){
                int v;
                while(s>>v)(key=="SIZE"?sizes:counts).push_back(v);
            }
            if(key=="POINTS")s>>n;
            if(key=="WIDTH")s>>w;
            if(key=="HEIGHT")s>>h;
            if(key=="DATA"){s>>format;break;}
        }
        require(format=="binary"||format=="ascii","Use binary or ASCII PCD");
        require(n>0&&n<=3000000&&int64_t(w)*h==n,"Invalid PCD dimensions");
        if(counts.empty())counts.resize(fields.size(),1);
        require(fields.size()==types.size()&&sizes.size()==fields.size()&&counts.size()==fields.size(),"Invalid fields");
        int stride=0,idx[4]={-1,-1,-1,-1};
        string names[]={"x","y","z","intensity"};
        for(size_t j=0;j<fields.size();j++){
            require(sizes[j]>0&&sizes[j]<=8&&counts[j]>0&&counts[j]<=32&&stride<=1024,"Invalid field size");
            for(int k=0;k<4;k++)if(names[k]==fields[j]){
                require(types[j]=="F"&&sizes[j]==4&&counts[j]==1,"XYZ and intensity must be float32");
                idx[k]=stride;
            }
            stride+=(format=="binary"?sizes[j]:1)*counts[j];
        }
        require(idx[0]>=0&&idx[1]>=0&&idx[2]>=0,"Missing XYZ");
        has_i=idx[3]>=0;
        vector<char> bytes(stride);
        vector<double> row(stride);
        for(int i=0;i<n;i++){
            if(format=="binary")f.read(bytes.data(),stride);
            else for(auto& d:row)f>>d;
            require(bool(f),"Truncated PCD");
            auto get=[&](int k){
                if(format!="binary")return row[idx[k]];
                float b;memcpy(&b,bytes.data()+idx[k],4);return double(b);
            };
            V q(get(0),get(1),get(2));
            if(!q.allFinite())continue;
            require(q.cwiseAbs().maxCoeff()<100000,"Expected local coordinates in metres");
            p.push_back(q);
            if(has_i)intensity.push_back(get(3));
        }
        require(p.size()>=300,"Too few valid points");
    }
};
struct Pose {
    M r=M::Identity();
    V t=V::Zero();
    V operator()(const V& p)const{return r*p+t;}
    double yaw()const{return atan2(r(1,0),r(0,0))/rad;}
};
struct Cell {
    int x,y,z;
    bool operator==(Cell b)const{return x==b.x&&y==b.y&&z==b.z;}
    struct Hash {size_t operator()(Cell v)const{
        return size_t(v.x)*73856093 ^ size_t(v.y)*19349663 ^ size_t(v.z)*83492791;
    }};
};
Cell cell(const V& p,double step){
    return {int(floor(p.x()/step)),int(floor(p.y()/step)),int(floor(p.z()/step))};
}
struct Sample {
    V p=V::Zero();
    M cov=M::Identity();
    int count=0;
    double structural=1;
};
struct Grid {
    double step;
    // XY offsets point into compact Z columns. Bound both buffers before
    // allocation; sparse or exceptionally tall scenes use the hash path.
    vector<int> columns, slots;
    int nx=0,ny=0,nz=0;
    Cell lower{};
    bool dense(const Points& p){
        if(p.empty())return false;
        V lo=p.front(),hi=lo;
        for(auto& v:p){lo=lo.cwiseMin(v);hi=hi.cwiseMax(v);}
        lower=cell(lo,step);
        Cell end=cell(hi,step);
        nx=end.x-lower.x+1;ny=end.y-lower.y+1;nz=end.z-lower.z+1;
        constexpr size_t limit=32u*1024*1024; // 128 MiB per grid
        size_t area=size_t(nx)*ny;
        if(area>limit/2 || nz>512 || getenv("PCD_SPARSE_ONLY"))return false;
        columns.resize(area);
        size_t total=0;
        for(auto& v:p){
            auto q=cell(v,step);
            int& offset=columns[(q.x-lower.x)*ny+q.y-lower.y];
            if(!offset){
                if(area+total+nz>limit){vector<int>().swap(columns);return false;}
                offset=int(total)+1;total+=nz;
            }
        }
        slots.resize(total);
        return true;
    }
    unordered_map<Cell,size_t,Cell::Hash> ids;
    vector<Sample> data;
    Grid(const Points& p,double size,bool normals=true):step(size){
        bool fast=dense(p);
        data.reserve(min(size_t(700000),p.size()));
        for(auto& v:p){
            Cell q=cell(v,size);
            size_t index;
            if(fast){
                int base=columns[(q.x-lower.x)*ny+q.y-lower.y]-1;
                int& id=slots[base+q.z-lower.z];
                if(!id){data.emplace_back();id=int(data.size());}
                index=id-1;
            }else{
                auto it=ids.emplace(q,data.size());
                if(it.second)data.emplace_back();
                index=it.first->second;
            }
            Sample& a=data[index];
            a.p+=v;a.count++;
        }
        for(auto& a:data)a.p/=a.count;
        if(!normals)return;
        // Regularized local surface covariance for voxel GICP.
        #pragma omp parallel for schedule(static)
        for(int i=0;i<int(data.size());i++){
            Sample& a=data[i];
            int n=0;
            M sum=M::Zero();
            V mu=V::Zero();
            neighbors(a.p,1,[&](const Sample& b){
                V d=b.p-a.p;sum+=d*d.transpose();mu+=d;n++;
            });
            if(n<4)continue;
            Eigen::SelfAdjointEigenSolver<M> eig(sum-mu*mu.transpose()/n);
            if(eig.eigenvalues()[1]>1e-8&&eig.eigenvalues()[0]<.25*eig.eigenvalues()[1]){
                V normal=eig.eigenvectors().col(0);
                a.cov=M::Identity()-.97*normal*normal.transpose();
            }
        }
    }
    template<class F> void neighbors(const V& p,int span,F fn)const{
        auto q=cell(p,step);
        if(!columns.empty()){
            int x=q.x-lower.x,y=q.y-lower.y,z=q.z-lower.z;
            for(int i=max(0,x-span);i<=min(nx-1,x+span);i++)
                for(int j=max(0,y-span);j<=min(ny-1,y+span);j++){
                    int base=columns[i*ny+j];
                    if(!base)continue;
                    for(int k=max(0,z-span);k<=min(nz-1,z+span);k++){
                        int id=slots[base-1+k];
                        if(id)fn(data[id-1]);
                    }
                }
            return;
        }
        for(int i=-span;i<=span;i++)for(int j=-span;j<=span;j++)for(int k=-span;k<=span;k++){
            auto it=ids.find({q.x+i,q.y+j,q.z+k});
            if(it!=ids.end())fn(data[it->second]);
        }
    }
    const Sample* nearest(const V& p,double gate,int span=1)const{
        const Sample* best=nullptr;
        double d=gate*gate;
        neighbors(p,span,[&](const Sample& s){
            double v=(s.p-p).squaredNorm();
            if(v<d){best=&s;d=v;}
        });
        return best;
    }
};
double quantile(vector<double> v,double f){
    if(v.empty())return 0;
    auto it=v.begin()+size_t((v.size()-1)*f);
    nth_element(v.begin(),it,v.end());
    return *it;
}
struct Level {
    V center;
    double low,high,underside=0;
    explicit Level(const Points& points){
        vector<double> x,y,z;
        for(auto& p:points){x.push_back(p.x());y.push_back(p.y());z.push_back(p.z());}
        low=quantile(z,.005);
        high=quantile(z,.995);
        auto peak=[&](double l,double h){
            map<int,int> hist;
            for(double v:z)if(v>=l&&v<=h)hist[int(round(v*20))]++;
            int count=0;double mode=l;
            for(auto [k,n]:hist)if(n>count){count=n;mode=k*.05;}
            return mode;
        };
        double base=peak(low-.2,low+min(1.2,(high-low)*.25));
        if(abs(base-low)<.32)low=base;
        high=peak(low+2.1,min(high+.1,low+6.5));
        if(high-low<2.2)high=quantile(z,.99);
        // Two dense horizontal modes near the top indicate a modeled slab.
        map<int,int> planes;
        for(double v:z)if(v>=high-.35&&v<=high+.04)planes[int(round(100*v))]++;
        int best=0;
        for(auto [key,n]:planes)if(key*.01<high-.065 && n>best && n>int(points.size()/12)){
            underside=key*.01;best=n;
        }
        center={quantile(x,.5),quantile(y,.5),low};
    }
    Points crop(const Points& p)const{
        Points q;
        for(auto& a:p)if(a.z()>=low-.3&&a.z()<=high+.4 &&
          (a-center).head<2>().squaredNorm()<65*65)q.push_back(a);
        return q;
    }
};
