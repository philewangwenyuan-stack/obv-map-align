#pragma once
#include "align.hpp"
#include <set>
#if defined(__x86_64__) && defined(__GNUC__)
#include <immintrin.h>
#define OBV_X86 1
#endif

// Exact Euclidean nearest point on the original BIM samples. Voxel centers
// from the optimizer are deliberately not used to measure residuals.
struct KD {
    Points p;
    vector<int> axis;
    struct Box{V lo,hi;};
    vector<Box> bounds;
#ifdef OBV_X86
    bool simd=__builtin_cpu_supports("avx2") && !getenv("PCD_DISABLE_SIMD");
    vector<double> x,y,z;
    __attribute__((target("avx2"))) double leaf(const V& q,int l,int r,double best)const{
        __m256d minimum=_mm256_set1_pd(best);
        for(;l+4<=r;l+=4){
            auto dx=_mm256_sub_pd(_mm256_loadu_pd(x.data()+l),_mm256_set1_pd(q.x()));
            auto dy=_mm256_sub_pd(_mm256_loadu_pd(y.data()+l),_mm256_set1_pd(q.y()));
            auto dz=_mm256_sub_pd(_mm256_loadu_pd(z.data()+l),_mm256_set1_pd(q.z()));
            // Match Eigen's three-component accumulation without FMA.
            auto d=_mm256_add_pd(_mm256_add_pd(_mm256_mul_pd(dx,dx),_mm256_mul_pd(dy,dy)),_mm256_mul_pd(dz,dz));
            minimum=_mm256_min_pd(minimum,d);
        }
        double lanes[4];_mm256_storeu_pd(lanes,minimum);
        for(double v:lanes)best=min(best,v);
        for(;l<r;l++)best=min(best,(p[l]-q).squaredNorm());
        return best;
    }
#endif
    KD(const Points& points):p(points),axis(points.size()),bounds(points.size()/8+1){
        build(0,p.size());
#ifdef OBV_X86
        if(simd){
            x.resize(p.size());y.resize(p.size());z.resize(p.size());
            for(size_t i=0;i<p.size();i++){x[i]=p[i].x();y[i]=p[i].y();z[i]=p[i].z();}
        }
#endif
    }
    void build(int l,int r){
        if(r-l<=16)return;
        V lo=p[l],hi=p[l];
        for(int i=l+1;i<r;i++){lo=lo.cwiseMin(p[i]);hi=hi.cwiseMax(p[i]);}
        Eigen::Index k;
        (hi-lo).maxCoeff(&k);
        int mid=(l+r)/2;
        // Adjacent internal split indices are at least eight apart
        // because leaves hold 8..16 points.
        bounds[mid/8]={lo,hi};
        axis[mid]=k;
        nth_element(p.begin()+l,p.begin()+mid,p.begin()+r,[k](const V& a,const V& b){return a[k]<b[k];});
        build(l,mid);build(mid,r);
    }
    void query(const V& q,int l,int r,double& best)const{
        if(r-l<=16){
#ifdef OBV_X86
            if(simd){best=leaf(q,l,r,best);return;}
#endif
            for(int i=l;i<r;i++)best=min(best,(p[i]-q).squaredNorm());
            return;
        }
        int m=(l+r)/2,k=axis[m];
        const auto& box=bounds[m/8];
        V gap=(box.lo-q).cwiseMax(q-box.hi).cwiseMax(0.);
        if(gap.squaredNorm()>best)return;
        double d=q[k]-p[m][k];
        if(d<0){query(q,l,m,best);if(d*d<best)query(q,m,r,best);}
        else {query(q,m,r,best);if(d*d<best)query(q,l,m,best);}
    }
    double distance(const V& q)const{
        double best=1e24;query(q,0,p.size(),best);return sqrt(best);
    }
};
J poseJson(const Pose& a){
    J j;
    j["x_m"]=a.t.x();j["y_m"]=a.t.y();j["z_m"]=a.t.z();
    j["roll_deg"]=atan2(a.r(2,1),a.r(2,2))/rad;
    j["pitch_deg"]=asin(clamp(-a.r(2,0),-1.,1.))/rad;
    j["yaw_deg"]=a.yaw();
    for(int i=0;i<4;i++)for(int k=0;k<4;k++)
        j["matrix"][i][k]=i==3?double(k==3):(k==3?a.t[i]:a.r(i,k));
    return j;
}
J stats(const vector<double>& d,double gate){
    J s;
    double sum=0,total=0;
    vector<double> hits;
    for(auto v:d){
        total+=v*v;
        if(v<=gate){hits.push_back(v);sum+=v*v;}
    }
    s["points"]=int(d.size());s["inliers"]=int(hits.size());
    s["inlier_ratio"]=d.empty()?0.:double(hits.size())/d.size();
    if(!hits.empty()){
        s["inlier_rmse_m"]=sqrt(sum/hits.size());
        s["inlier_p95_m"]=quantile(hits,.95);
    }
    if(!d.empty()){
        s["rmse_m"]=sqrt(total/d.size());
        s["median_m"]=quantile(d,.5);
        s["p95_m"]=quantile(d,.95);
    }
    return s;
}
struct Writer {
    ofstream file;
    Writer(string path,int n,string field):file(path,ios::binary){
        bool extra=!field.empty();
        file<<"# .PCD v0.7\nVERSION 0.7\nFIELDS x y z"<<(extra?" "+field:"")
            <<"\nSIZE 4 4 4"<<(extra?" 4":"")<<"\nTYPE F F F"<<(extra?" F":"")
            <<"\nCOUNT 1 1 1"<<(extra?" 1":"")<<"\nWIDTH "<<n
            <<"\nHEIGHT 1\nVIEWPOINT 0 0 0 1 0 0 0\nPOINTS "<<n<<"\nDATA binary\n";
    }
    void add(const V& p){
        float xyz[]={float(p.x()),float(p.y()),float(p.z())};
        file.write((char*)xyz,sizeof xyz);
    }
    template<class T> void extra(T v){static_assert(sizeof(T)==4);file.write((char*)&v,4);}
    void finish(){file.close();require(bool(file),"PCD write failed");}
};
void output(string root,const Cloud& ref,const Cloud& mov,const Points& aligned,const vector<double>& d,const J& flags){
    if(flags.get("aligned_pcd",true).asBool()){
        Writer w(root+"/aligned.pcd",aligned.size(),mov.has_i?"intensity":"");
        for(size_t i=0;i<aligned.size();i++){w.add(aligned[i]);if(mov.has_i)w.extra(mov.intensity[i]);}
        w.finish();
    }
    if(flags.get("overlay_pcd",true).asBool()){
        Writer w(root+"/overlay.pcd",aligned.size()+ref.p.size(),"rgb");
        for(auto& p:ref.p){w.add(p);w.extra(0x3486e8u);}
        for(auto& p:aligned){w.add(p);w.extra(0xff841du);}
        w.finish();
    }
    if(flags.get("deviation_pcd",true).asBool()){
        Writer w(root+"/deviation.pcd",aligned.size(),"rgb");
        for(size_t i=0;i<aligned.size();i++){
            w.add(aligned[i]);
            w.extra(d[i]<=.05?0x19bd84u:d[i]<=.15?0xf7b536u:0xe74b4bu);
        }
        w.finish();
    }
}
J evaluate(const Cloud& ref,const Cloud& mov,const Level& la,const Level& lb,
           const vector<Hyp>& c,const J& opts,unique_ptr<KD>& index,Points& aligned,vector<double>& d){
    J j;
    j["direction"]="moving_to_reference";
    j["reference_points"]=int(ref.p.size());j["moving_points"]=int(mov.p.size());
    j["status"]="no_match";j["aligned_pose"]=J();j["candidate_pose"]=J();
    j["review_reasons"]=J(Json::arrayValue);
    j["reference_low_m"]=la.low;j["moving_low_m"]=lb.low;
    if(la.underside>0)j["reference_slab_underside_m"]=la.underside;
    if(c.empty()||c[0].score<.03){
        j["review_reasons"].append("insufficient_structure");
        return j;
    }
    double gate=opts.get("inlier_distance_m",.15).asDouble();
    j["inlier_distance_m"]=gate;
    auto pose=c.front().pose;
    j["candidate_pose"]=poseJson(pose);
    for(auto& h:c){
        J a=poseJson(h.pose);a["score"]=h.score;j["candidates"].append(a);
    }
    if(!index)index=make_unique<KD>(ref.p);
    const KD& kd=*index;
    aligned.resize(mov.p.size());
    d.resize(mov.p.size());
    vector<double> walls,hold,ceiling,beam,ground;
    #pragma omp parallel for schedule(dynamic,512)
    for(int i=0;i<int(mov.p.size());i++){
        aligned[i]=pose(mov.p[i]);
        d[i]=kd.distance(aligned[i]);
    }
    set<pair<int,int>> cells;
    for(size_t i=0;i<d.size();i++){
        double z=mov.p[i].z();
        if(z>lb.low+.45 && z<lb.high-1.0){
            walls.push_back(d[i]);
            if(i%5==0)hold.push_back(d[i]);
            if(d[i]<=gate)cells.emplace(int(floor(aligned[i].x()/3)),int(floor(aligned[i].y()/3)));
        }else if(abs(z-lb.high)<.13)ceiling.push_back(d[i]);
        else if(abs(z-lb.low)<.15)ground.push_back(d[i]);
        else if(z>=lb.high-1.0&&z<lb.high-.13)beam.push_back(d[i]);
    }
    auto& m=j["metrics"];
    m["all"]=stats(d,gate);m["middle_band"]=stats(walls,gate);
    m["held_out_middle_band"]=stats(hold,gate);m["ceiling_band"]=stats(ceiling,gate);
    m["beam_band"]=stats(beam,gate);m["floor_band"]=stats(ground,gate);
    m["supported_3m_cells"]=int(cells.size());
    double ratio=m["held_out_middle_band"]["inlier_ratio"].asDouble();
    double overall=m["all"]["inlier_ratio"].asDouble();
    auto& reasons=j["review_reasons"];
    if(hold.size()<60||ratio<.35)reasons.append("low_vertical_structure_support");
    if(overall<.45)reasons.append("low_total_overlap");
    if(cells.size()<6)reasons.append("limited_spatial_distribution");
    if(c.size()>1 && c[1].score>=.87*c[0].score)reasons.append("ambiguous_alternative");
    if(pose.r(2,2)<cos(5*rad))reasons.append("excessive_tilt");
    if(m["all"]["inlier_rmse_m"].asDouble()>.07)reasons.append("high_inlier_error");
    if(overall<.06 || walls.size()<60 || ratio<.035 || cells.size()<2){
        j["candidate_pose"]=J();
        j.removeMember("candidates");
        reasons.append("insufficient_support");
        return j;
    }
    if(reasons.empty()){j["status"]="accepted";j["aligned_pose"]=j["candidate_pose"];}
    else j["status"]="needs_review";

    return j;
}
