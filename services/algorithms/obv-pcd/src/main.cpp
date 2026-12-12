#include "geometry.hpp"
#include <fstream>
#include <curl/curl.h>
#include <zip.h>

#include <charconv>

string base64url(View s) {
    constexpr char abc[]="ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    unsigned value=0,bits=0;
    string out;
    for(unsigned char c:s) {
        value=(value<<8)|c;
        bits+=8;
        while(bits>=6) { bits-=6; out+=abc[(value>>bits)&63]; }
    }
    if(bits) out+=abc[(value<<(6-bits))&63];
    return out;
}

struct Upstream : runtime_error { using runtime_error::runtime_error; };
struct Viewing {
    string base,token,folder;
    explicit Viewing(const J& req) {
        auto server=getenv("BIMBASE_URL");
        if(!server || !*server) throw Upstream("BIMBASE_URL is not configured");
        base=server;
        if(base.ends_with("/")) base.pop_back();
        check(base.starts_with("https://") || base.starts_with("http://"),"Invalid BIMBASE_URL");
        token=req.at("access_token");
        check(token.size()>0 && token.size()<16384 && all_of(token.begin(),token.end(),[](unsigned char c){return c>32 && c<127;}),"Invalid access_token");
        check(req.contains("manifest_urn")!=req.contains("viewing"),"Provide manifest_urn or viewing");
        string urn;
        if(req.contains("manifest_urn")) urn=req.at("manifest_urn");
        else {
            const auto& root=req.at("viewing");
            check(root.at("status")=="success","Viewing result is not ready");
            vector<string> choices;
            auto visit=[&](auto&& self,const J& n,bool in3d,int depth)->void {
                check(depth<48,"Viewing tree too deep");
                if(n.value("type","")=="geometry") in3d=n.value("role","")=="3d";
                if(in3d && n.value("type","")=="resource" && n.value("role","")=="graphics") {
                    string u=n.at("urn");
                    if(u.ends_with("/manifest.json")) choices.push_back(u);
                }
                if(n.contains("children")) for(auto& c:n.at("children")) self(self,c,in3d,depth+1);
            };
            visit(visit,root,false,0);
            check(choices.size()==1,"Expected one 3D graphics manifest; specify manifest_urn");
            urn=choices.front();
            if(urn.starts_with("$file$/")) urn=root.at("urn").get<string>()+urn.substr(6);
        }
        check(urn.starts_with("urn:bimbox.object:translation_result_v2/") && urn.ends_with("/manifest.json")
            && urn.size()<4096 && urn.find("/../")==string::npos,"Expected full translation result manifest_urn");
        folder=urn.substr(0,urn.rfind('/')+1);
    }
    static size_t append(char* p,size_t size,size_t count,void* arg) noexcept {
        auto& out=*static_cast<string*>(arg);
        if(size*count>96*MB-out.size()) return 0;
        try { out.append(p,size*count); return size*count; } catch(...) {return 0;}
    }
    string operator()(const string& path) const {
        unique_ptr<CURL,decltype(&curl_easy_cleanup)> h(curl_easy_init(),curl_easy_cleanup);
        check(bool(h),"HTTP initialization failed");
        string url=base+"/bimserver/viewing/v3/items/"+base64url(folder+path)+"?objectKeyEncoding=base64";
        unique_ptr<curl_slist,decltype(&curl_slist_free_all)> headers(
            curl_slist_append(nullptr,("Authorization: Bearer "+token).c_str()),curl_slist_free_all);
        check(bool(headers),"HTTP header error");
        string data;
        curl_easy_setopt(h.get(),CURLOPT_URL,url.c_str());
        curl_easy_setopt(h.get(),CURLOPT_HTTPHEADER,headers.get());
        curl_easy_setopt(h.get(),CURLOPT_CONNECTTIMEOUT,4L);
        curl_easy_setopt(h.get(),CURLOPT_TIMEOUT,15L);
        curl_easy_setopt(h.get(),CURLOPT_NOSIGNAL,1L);
        curl_easy_setopt(h.get(),CURLOPT_WRITEFUNCTION,&append);
        curl_easy_setopt(h.get(),CURLOPT_WRITEDATA,&data);
        if(curl_easy_perform(h.get())!=CURLE_OK) throw Upstream("BIMBase resource transfer failed");
        long code=0;
        curl_easy_getinfo(h.get(),CURLINFO_RESPONSE_CODE,&code);
        if(code!=200) throw Upstream("BIMBase items HTTP "+to_string(code));
        return data;
    }
};
struct Archive {
    unique_ptr<zip_t,decltype(&zip_discard)> zip{nullptr,zip_discard};
    string root;
    explicit Archive(const string& bytes) {
        zip_error_t err;
        zip_error_init(&err);
        auto source=zip_source_buffer_create(bytes.data(),bytes.size(),0,&err);
        if(source) {
            zip.reset(zip_open_from_source(source,ZIP_RDONLY,&err));
            if(!zip) zip_source_free(source);
        }
        zip_error_fini(&err);
        check(bool(zip),"Invalid LOD ZIP");
        auto n=zip_get_num_entries(zip.get(),0);
        check(n>0 && n<=50000,"Invalid ZIP entry count");
        int found=0;
        for(int i=0;i<n;i++) {
            auto name=zip_get_name(zip.get(),i,0);
            check(name!=nullptr,"Invalid ZIP filename");
            string p=name;
            if(p=="manifest.json" || p.ends_with("/manifest.json")) {
                root=p.substr(0,p.size()-13);
                ++found;
            }
        }
        check(found==1,"Expected one manifest.json");
    }
    string operator()(const string& path) const {
        string name=root+path;
        zip_stat_t st{};
        check(zip_stat(zip.get(),name.c_str(),0,&st)==0 && st.size>0 && st.size<=96*MB,"Missing or oversized ZIP entry");
        unique_ptr<zip_file_t,decltype(&zip_fclose)> f(zip_fopen(zip.get(),name.c_str(),0),zip_fclose);
        string data(st.size,'\0');
        check(f && zip_fread(f.get(),data.data(),st.size)==int64_t(st.size),"Corrupt ZIP entry");
        return data;
    }
};

static double resolution(const string& s) {
    double value=0;
    auto r=from_chars(s.data(),s.data()+s.size(),value);
    check(r.ec==errc() && r.ptr==s.data()+s.size(),"Invalid resolution_m");
    return value;
}
// The Rust service owns transport and input validation. Only private
// job directories cross the pipe. Never log tokens or request bodies.
static J convert(const string& line) {
    auto request=J::parse(line);
    string root=request.at("dir");
    ifstream file(root+"/input",ios::binary|ios::ate);
    check(file && file.tellg()>0 && file.tellg()<=streamoff(32*MB),"Invalid input size");
    string bytes(file.tellg(),'\0');
    file.seekg(0);
    check(bool(file.read(bytes.data(),bytes.size())),"Read failed");
    unique_ptr<Archive> zip;
    unique_ptr<Viewing> viewing;
    function<string(const string&)> reader;
    double step=0.05;
    if(request.at("json")==true){
        auto j=J::parse(bytes);
        step=j.value("resolution_m",step);
        viewing=make_unique<Viewing>(j);
        reader=cref(*viewing);
    }else{
        step=resolution(request.at("step").get<string>());
        zip=make_unique<Archive>(bytes);
        reader=cref(*zip);
    }
    cout<<"sampling"<<endl;
    Converter c(step,reader);
    c.run();
    cout<<"writing"<<endl;
    ofstream out(root+"/model.pcd",ios::binary);
    out<<c.cloud.pcd();
    out.close();
    check(bool(out),"Cannot write PCD");
    return {{"status",200},{"points",c.cloud.seen.size()},{"b3dm-faces",c.bfaces},
            {"i3dm-faces",c.ifaces},{"instances",c.instances}};
}

int main(int argc,char** argv) {
    try {
        if(argc==3 || argc==4) {
            ifstream in(argv[1],ios::binary|ios::ate);
            check(in && in.tellg()>0 && in.tellg()<=streamoff(32*MB),"Invalid input size");
            string bytes(in.tellg(),'\0');
            in.seekg(0);
            check(bool(in.read(bytes.data(),bytes.size())),"Cannot read ZIP");
            Archive zip(bytes);
            Converter c(argc==4?resolution(argv[3]):0.05,cref(zip));
            c.run();
            ofstream out(argv[2],ios::binary);
            out<<c.cloud.pcd();
            out.close();
            check(bool(out),"Cannot write PCD");
            cout<<c.bfaces<<" + "<<c.ifaces<<" faces, "<<c.instances<<" instances, "<<c.cloud.seen.size()<<" points\n";
            return 0;
        }
        check(argc==2 && string(argv[1])=="--worker","Usage: obv-pcd input.zip output.pcd [resolution_m] or --worker");
        check(curl_global_init(CURL_GLOBAL_DEFAULT)==CURLE_OK,"curl init failed");
        string line;
        while(getline(cin,line)){
            J r;
            try {r=convert(line);}
            catch(const Upstream& e){r={{"status",502},{"error",e.what()}};}
            catch(const J::exception&){r={{"status",422},{"error","Invalid input, JSON or unsupported model schema"}};}
            catch(const runtime_error& e){r={{"status",422},{"error",e.what()}};}
            catch(...){r={{"status",500},{"error","Conversion failed"}};}
            cout<<r.dump()<<endl;
        }
        return 0;
    } catch(const exception& e) {cerr<<e.what()<<'\n';return 1;}
}
