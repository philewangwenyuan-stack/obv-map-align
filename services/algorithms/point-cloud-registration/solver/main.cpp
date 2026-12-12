#include "report.hpp"
// A worker owns one reference. Compare all bytes, never a user filename.
struct Cache {
    unique_ptr<Reference> reference;
    unique_ptr<KD> index;
    string bytes;
    string prepare(const string& path,bool enabled){
        string next;
        if(enabled){
            ifstream f(path,ios::binary|ios::ate);
            require(f && f.tellg()>0 && f.tellg()<=32*1024*1024,"Bad reference size");
            next.resize(size_t(f.tellg()));
            f.seekg(0);require(bool(f.read(next.data(),next.size())),"Reference read failed");
            if(reference && bytes==next)return "hit";
        }
        reference.reset();index.reset();
        bytes=move(next);
        reference=make_unique<Reference>(path);
        return enabled?"miss":"off";
    }
};
void run(Cache& cache,const string& refpath,const string& movpath,const string& root,
         const string& options,bool worker){
        J o(Json::objectValue);
        if(!options.empty()&&ifstream(options).good()){ifstream f(options);f>>o;}
        require(o.isObject() && o.get("mode","auto")=="auto" && o.get("gravity_aligned",true).asBool()
            && o.get("coarse_method","fft_2d")=="fft_2d" && o.get("fine_method","vgicp")=="vgicp","Unsupported mode");
        double voxel=o.get("voxel_size_m",.05).asDouble();
        double gate=o.get("inlier_distance_m",.15).asDouble();
        require(voxel>=.035&&voxel<=.15&&gate>=.05&&gate<=.25,"Invalid distance settings");
        Weights weights;
        if(o.isMember("structure_weights")){
            const J& w=o["structure_weights"];
            require(w.isObject(),"Invalid structure_weights");
            for(auto k:w.getMemberNames()){
                double value=w[k].asDouble();
                require(value>0&&value<=5,"Invalid weight");
                if(k=="column")weights.column=value;
                else if(k=="interior_wall")weights.interior=value;
                else if(k=="exterior_wall")weights.exterior=value;
                else if(k=="floor")weights.floor=value;
                else if(k=="vertical")weights.vertical=value;
                else if(k=="horizontal")weights.horizontal=value;
                else throw invalid_argument("Unknown structure weight");
            }
        }
        require(o.get("partial_overlap",true).asBool(),"Only partial overlap mode supported");
        bool enabled=worker && !getenv("PCD_DISABLE_CACHE");
        if(worker && getenv("ALGO_PROGRESS"))cout<<"reading"<<endl;
        string state=cache.prepare(refpath,enabled);
        Cloud mov(movpath);
        Level b(mov.p);
        Points fit;
        for(size_t i=0;i<mov.p.size();i++)if(i%5)fit.push_back(mov.p[i]);
        auto& ref=*cache.reference;
        if(worker && getenv("ALGO_PROGRESS"))cout<<"coarse"<<endl;
        auto solutions=solve(ref,b.crop(fit),b,weights,voxel);
        Points aligned;
        vector<double> distances;
        if(worker && getenv("ALGO_PROGRESS"))cout<<"validation"<<endl;
        J j=evaluate(ref.cloud,mov,ref.level,b,solutions,o,cache.index,aligned,distances);
        bool files=j["status"]!="no_match"&&!o.get("pose_only",false).asBool();
        ofstream out(root+"/result.json");
        out<<j;out.close();require(bool(out),"Result write failed");
        if(worker)cout<<"pose "<<state<<endl;
        try{
            if(files)output(root,ref.cloud,mov,aligned,distances,o["output"]);
        }catch(const exception&){
            if(!worker)throw;
            cout<<"output_error"<<endl;
            return;
        }
        if(worker)cout<<"done"<<endl;
        else cout<<j["status"].asString()<<"\n";
}
int main(int argc,char** argv){
    cv::setNumThreads(1);
    int n=getenv("PCD_THREADS")?atoi(getenv("PCD_THREADS")):8;
    omp_set_num_threads(clamp(n,1,16));
    Cache cache;
    if(argc==2 && string(argv[1])=="--worker"){
        string root;
        while(getline(cin,root)){
            try{
                run(cache,root+"/reference_pcd",root+"/moving_pcd",root,root+"/options",true);
            }catch(const exception&){
                cout<<"invalid"<<endl;
            }
        }
        return 0;
    }
    try{
        require(argc==4||argc==5,"register3d reference.pcd moving.pcd output_dir [options.json]");
        run(cache,argv[1],argv[2],argv[3],argc==5?argv[4]:"",false);
    }catch(const exception& e){cerr<<e.what()<<"\n";return 1;}
}
