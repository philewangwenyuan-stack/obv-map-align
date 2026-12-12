#pragma once
#include "cloud.hpp"
struct Hyp { Pose pose;double score; };
bool distinct(const Pose& a,const Pose& b,const V& pivot){
    return abs(remainder(a.yaw()-b.yaw(),360))>6 || (a(pivot)-b(pivot)).norm()>.95;
}
// Circular correlations are padded to contain both central floor footprints.
constexpr int side=600;
constexpr double pixel=.18;
vector<V> project(const Points& points,const Level& level){
    Grid bins(points,.16,false);
    vector<V> pts;
    for(auto& a:bins.data){
        V p=a.p-level.center;
        if(p.z()>.45&&p.z()<level.high-level.low-.85&&p.head<2>().norm()<26.8)pts.push_back(p);
    }
    return pts;
}
cv::Mat raster(const Points& ps,const M& r){
    cv::Mat a=cv::Mat::zeros(side,side,CV_32F);
    for(auto& p:ps){
        V q=r*p;
        float& v=a.at<float>(side/2+int(round(q.y()/pixel)),side/2+int(round(q.x()/pixel)));
        v=min(4.f,v+1);
    }
    return a;
}
cv::Mat spectrum(const Points& ref,const Level& level){
    auto p=project(ref,level);
    if(p.size()<60)return {};
    cv::Mat field=raster(p,M::Identity()),spec;
    cv::GaussianBlur(field,field,{9,9},1.25);
    cv::dft(field,spec,cv::DFT_COMPLEX_OUTPUT);
    return spec;
}
vector<Hyp> coarse(const cv::Mat& spec,const Points& mov,const Level& a,const Level& b){
    auto pb=project(mov,b);
    if(spec.empty()||pb.size()<60)return {};
    vector<vector<Hyp>> found(180);
    #pragma omp parallel for schedule(dynamic)
    for(int k=0;k<180;k++){
        M r=Eigen::AngleAxisd((k*2-180)*rad,V::UnitZ()).toRotationMatrix();
        cv::Mat grid=raster(pb,r),z,c;
        cv::dft(grid,z,cv::DFT_COMPLEX_OUTPUT);
        cv::mulSpectrums(spec,z,z,0,true);
        cv::idft(z,c,cv::DFT_REAL_OUTPUT|cv::DFT_SCALE);
        for(int j=0;j<3;j++){
            double score;
            cv::Point loc;
            cv::minMaxLoc(c,nullptr,&score,nullptr,&loc);
            auto offset=[](int i){return pixel*(i>side/2?i-side:i);};
            V t=a.center-r*b.center+V(offset(loc.x),offset(loc.y),0);
            found[k].push_back({{r,t},score});
            for(int y=-6;y<=6;y++)for(int x=-6;x<=6;x++)
                c.at<float>((loc.y+side+y)%side,(loc.x+side+x)%side)=0;
        }
    }
    vector<Hyp> all,out;
    for(auto& h:found)all.insert(all.end(),h.begin(),h.end());
    stable_sort(all.begin(),all.end(),[](auto& x,auto& y){return x.score>y.score;});
    for(auto& h:all){
        bool ok=true;
        for(auto& old:out)if(!distinct(old.pose,h.pose,b.center))ok=false;
        if(ok)out.push_back(h);
        if(out.size()>=16)break;
    }
    return out;
}

struct Weights {
    double vertical=1,horizontal=.2,column=1,interior=1,exterior=1,floor=1;
};
// Optional geometric proxies for unlabeled BIM point clouds. A compact
// isolated footprint suggests a column. Slab edges distinguish outer walls.
void label(Grid& target,const Points& ref,const Level& l,Weights w){
    if(w.column==1 && w.interior==1 && w.exterior==1 && w.floor==1)return;
    constexpr int width=1400;
    auto xy=[&](const V& v){
        return cv::Point(int(round((v.x()-l.center.x())*10))+width/2,
                         int(round((v.y()-l.center.y())*10))+width/2);
    };
    cv::Mat mid=cv::Mat::zeros(width,width,CV_8U),roof=mid.clone();
    for(const V& p:ref){
        auto pt=xy(p);
        if(p.z()>l.low+.5&&p.z()<l.high-1)mid.at<uchar>(pt)=255;
        if(p.z()>l.high-.8)roof.at<uchar>(pt)=255;
    }
    auto kernel=cv::getStructuringElement(cv::MORPH_RECT,{3,3});
    cv::morphologyEx(mid,mid,cv::MORPH_CLOSE,kernel);
    cv::morphologyEx(roof,roof,cv::MORPH_CLOSE,kernel,{-1,-1},2);
    cv::Mat ids,stats,centers,distance;
    cv::connectedComponentsWithStats(mid,ids,stats,centers);
    cv::distanceTransform(roof,distance,cv::DIST_L2,3);
    for(auto& a:target.data){
        auto pt=xy(a.p);
        if(a.p.z()<l.low+.3){a.structural=w.floor;continue;}
        if(a.p.z()>l.high-.85)continue;
        int id=ids.at<int>(pt);
        if(id && stats.at<int>(id,cv::CC_STAT_WIDTH)<=16 && stats.at<int>(id,cv::CC_STAT_HEIGHT)<=16){
            a.structural=w.column;
        }else a.structural=distance.at<float>(pt)<7?w.exterior:w.interior;
    }
}
double weight(const V& p,const Level& l,Weights w){
    return (p.z()>l.low+.35 && p.z()<l.high-.8)?w.vertical:w.horizontal;
}
void refine(Pose& pose,const Grid& target,const Grid& source,const Level& level,Weights weights,int iterations){
    // Independent point contributions, folded in source order to preserve
    // the original floating-point reduction (also across thread counts).
    struct Term {
        Eigen::Matrix<double,6,6> h;
        Eigen::Matrix<double,6,1> g;
        bool used;
    };
    const bool parallel=!omp_in_parallel() && source.data.size()>2048;
    vector<Term> terms(parallel?min(size_t(16384),source.data.size()):0);
    for(int it=0;it<iterations;it++){
        const V pivot=pose(level.center);
        Eigen::Matrix<double,6,6> h=Eigen::Matrix<double,6,6>::Zero();
        Eigen::Matrix<double,6,1> g=Eigen::Matrix<double,6,1>::Zero();
        int count=0;
        auto compute=[&](const Sample& a,Term* out){
            V p=pose(a.p);
            auto b=target.nearest(p,target.step*1.5);
            if(!b){if(out)out->used=false;return;}
            V delta=p-b->p,q=p-pivot;
            Eigen::Matrix<double,3,6> jac;
            jac<<0,q.z(),-q.y(),1,0,0, -q.z(),0,q.x(),0,1,0, q.y(),-q.x(),0,0,0,1;
            M info=(b->cov+pose.r*a.cov*pose.r.transpose()).inverse();
            info*=b->structural*weight(a.p,level,weights)/(1+delta.squaredNorm()/(target.step*target.step));
            Eigen::Matrix<double,6,3> jt=jac.transpose()*info;
            if(out){
                out->used=true;
                out->h.noalias()=jt*jac;
                out->g.noalias()=jt*delta;
            }else{
                h.noalias()+=jt*jac;
                g.noalias()+=jt*delta;
                count++;
            }
        };
        if(parallel){
            for(size_t first=0;first<source.data.size();first+=terms.size()){
                int len=int(min(terms.size(),source.data.size()-first));
                #pragma omp parallel for schedule(static)
                for(int i=0;i<len;i++)compute(source.data[first+i],&terms[i]);
                for(int i=0;i<len;i++)if(terms[i].used){h+=terms[i].h;g+=terms[i].g;count++;}
            }
        }else for(const auto& a:source.data)compute(a,nullptr);
        if(count<60)break;
        Eigen::Matrix<double,6,1> dx=-h.ldlt().solve(g);
        if(!dx.allFinite()||dx.norm()<1e-5)break;
        V omega=dx.head<3>();
        M r=Eigen::AngleAxisd(omega.norm(),omega.normalized()).toRotationMatrix();
        pose.r=r*pose.r;
        pose.t=r*(pose.t-pivot)+pivot+dx.tail<3>();
    }
}
double quality(const Pose& p,const Grid& target,const Grid& source,const Level& level){
    double hits=0,n=0;
    for(auto& v:source.data){
        double w=weight(v.p,level,{1,.12});
        n+=w;
        V q=p(v.p);
        auto a=target.nearest(q,target.step*1.5);
        if(a)hits+=w/(1+(q-a->p).squaredNorm()/(target.step*target.step));
    }
    return hits/max(n,1.);
}
struct Reference {
    Cloud cloud;
    Level level;
    Points cropped,visible;
    cv::Mat spec;
    map<double,unique_ptr<Grid>> grids;
    bool masked=false;
    array<double,5> config{};
    explicit Reference(const string& path):cloud(path),level(cloud.p),cropped(level.crop(cloud.p)),spec(spectrum(cropped,level)){}
    void configure(bool slab,Weights w,double voxel){
        array<double,5> key={voxel,w.column,w.interior,w.exterior,w.floor};
        if(config!=key||masked!=slab){
            grids.clear();masked=slab;config=key;
        }
        if(slab&&visible.empty())for(auto& p:cropped)if(p.z()<=level.underside+.02)visible.push_back(p);
    }
    const Grid& grid(double s,Weights w){
        auto& ptr=grids[s];
        if(!ptr){
            auto g=make_unique<Grid>(masked?visible:cropped,s);
            label(*g,cropped,level,w);
            ptr=move(g);
        }
        return *ptr;
    }
};
vector<Hyp> solve(Reference& ref,const Points& b,const Level& lb,Weights weights,double voxel){
    const Level& la=ref.level;
    auto candidates=coarse(ref.spec,b,la,lb);
    if(getenv("ALGO_PROGRESS"))std::cout<<"refining"<<std::endl;
    const bool slab=la.underside>0 && !lb.underside && abs((la.underside-la.low)-(lb.high-lb.low))<.35;
    ref.configure(slab,weights,voxel);
    for(double s:{.38,.18,max(.09,voxel)}){
        if(candidates.empty())break;
        if(slab && s==.18)for(auto& c:candidates){
            V top=lb.center;top.z()=lb.high;
            c.pose.t.z()+=la.underside-c.pose(top).z();
        }
        const Grid& target=ref.grid(s,weights);
        Grid source(b,s);
        #pragma omp parallel for schedule(dynamic) if(candidates.size()>=4)
        for(int i=0;i<int(candidates.size());i++){
            auto& h=candidates[i];
            refine(h.pose,target,source,lb,weights,12);
            h.score=quality(h.pose,target,source,lb);
        }
        stable_sort(candidates.begin(),candidates.end(),[](auto& x,auto& y){return x.score>y.score;});
        vector<Hyp> keep;
        for(auto& h:candidates){
            bool ok=true;
            for(auto& old:keep)if(!distinct(old.pose,h.pose,lb.center))ok=false;
            if(ok)keep.push_back(h);
            if(keep.size()==(s>.3?6u:3u))break;
        }
        swap(candidates,keep);
    }
    if(!candidates.empty()&&voxel<.09){
        const Grid& target=ref.grid(voxel,weights);
        Grid source(b,voxel);
        refine(candidates.front().pose,target,source,lb,weights,8);
    }
    return candidates;
}
