// All coordinates are in the same local frame, in metres. No implicit registration.
#include <algorithm>
#include <array>
#include <cmath>
#include <cstring>
#include <cstdint>
#include <fstream>
#include <iostream>
#include <iomanip>
#include <limits>
#include <numeric>
#include <sstream>
#include <string>
#include <vector>
using namespace std;
using P=array<double,3>;
using XY=array<double,2>;
void check(bool b,const char* reason){if(!b)throw runtime_error(reason);}
double sq(double v){return v*v;}
double dist2(const P&a,const P&b){return sq(a[0]-b[0])+sq(a[1]-b[1])+sq(a[2]-b[2]);}
struct Cloud{
 vector<P> p;
 vector<float> intensity;
 size_t skipped=0;
 explicit Cloud(const string& path){
  ifstream in(path,ios::binary);
  string line,format;
  vector<string> fields,types;
  vector<int> sizes,counts;
  int64_t w=0,h=0,n=0;
  while(getline(in,line)){
   check(in.tellg()>=0 && in.tellg()<65536,"bad header");
   istringstream row(line); string k,v;row>>k;
   if(k=="WIDTH")row>>w;
   if(k=="HEIGHT")row>>h;
   if(k=="POINTS")row>>n;
   if(k=="DATA"){row>>format;break;}
   if(k=="FIELDS"||k=="TYPE")while(row>>v)(k=="FIELDS"?fields:types).push_back(v);
   if(k=="SIZE"||k=="COUNT"){int i;while(row>>i)(k=="SIZE"?sizes:counts).push_back(i);}
  }
  check(n>0&&n<=3000000&&w>0&&w<=n&&h>0&&h<=n&&w*h==n,"PCD dimensions");
  bool binary=format=="binary";
  check(binary||format=="ascii","PCD format");
  if(counts.empty())counts.assign(fields.size(),1);
  check(sizes.size()==fields.size()&&types.size()==fields.size()&&counts.size()==fields.size(),"PCD fields");
  int offset[]={-1,-1,-1,-1},stride=0;
  string names[]={"x","y","z","intensity"};
  for(size_t i=0;i<fields.size();i++){
   check(sizes[i]>0&&sizes[i]<=8&&counts[i]>0&&counts[i]<=32&&stride<1024,"bad stride");
   for(int j=0;j<4;j++)if(fields[i]==names[j]){
    if(j==3&&(types[i]!="F"||sizes[i]!=4))continue;
    check(offset[j]<0&&types[i]=="F"&&sizes[i]==4&&counts[i]==1,"expected float32");
    offset[j]=stride;
   }
   stride+=counts[i]*(binary?sizes[i]:1);
  }
  check(offset[0]>=0&&offset[1]>=0&&offset[2]>=0,"missing XYZ");
  vector<char> buf(stride);
  vector<double> vals(stride);
  p.reserve(n);
  for(int64_t i=0;i<n;i++){
   if(binary)in.read(buf.data(),stride);
   else for(double& x:vals){string token;in>>token;size_t used=0;x=stod(token,&used);check(used==token.size(),"invalid scalar");}
   check(bool(in),"truncated PCD");
   auto value=[&](int j)->double{
    if(!binary)return vals[offset[j]];
    float x;memcpy(&x,buf.data()+offset[j],4);return x;
   };
   P q{value(0),value(1),value(2)};
   if(!all_of(q.begin(),q.end(),[](double x){return isfinite(x);})){skipped++;continue;}
   for(double x:q)check(abs(x)<100000,"local coordinates required");
   p.push_back(q);
   if(offset[3]>=0)intensity.push_back(float(value(3)));
  }
  check(!p.empty(),"no valid points");
 }
};

// Median-split tree. The radius traversal consumes visited nodes, avoiding
// quadratic work on dense components and repeated measurements.
struct Tree{
 const vector<P>& p;
 vector<int> order,live;
 vector<unsigned char> axis;
 Tree(const vector<P>& points,vector<int> ids):p(points),order(move(ids)),live(order.size()),axis(order.size()){build(0,order.size());}
 void build(int l,int r){
  if(l>=r)return;
  int m=(l+r)/2;
  P lo=p[order[l]],hi=lo;
  for(int i=l+1;i<r;i++)for(int k=0;k<3;k++){
   lo[k]=min(lo[k],p[order[i]][k]);hi[k]=max(hi[k],p[order[i]][k]);
  }
  int a=0;
  for(int j=1;j<3;j++)if(hi[j]-lo[j]>hi[a]-lo[a])a=j;
  axis[m]=a;live[m]=r-l;
  nth_element(order.begin()+l,order.begin()+m,order.begin()+r,[&](int i,int j){return p[i][a]<p[j][a];});
  build(l,m);build(m+1,r);
 }
 void nearest(const P&q,int l,int r,double&best)const{
  if(l>=r||best==0)return;
  int m=(l+r)/2,k=axis[m]; const P&v=p[order[m]];
  best=min(best,dist2(q,v));
  double dx=q[k]-v[k];
  if(dx<0){nearest(q,l,m,best);if(dx*dx<best)nearest(q,m+1,r,best);}
  else{nearest(q,m+1,r,best);if(dx*dx<best)nearest(q,l,m,best);}
 }
 int collect(const P&q,int l,int r,double radius,vector<char>&seen,vector<int>&queue){
  if(l>=r)return 0;
  int m=(l+r)/2,k=axis[m],id=order[m];
  if(!live[m])return 0;
  double dx=q[k]-p[id][k];
  int hits=0;
  if(!seen[id]&&dist2(q,p[id])<=sq(radius)){seen[id]=1;queue.push_back(id);hits++;}
  if(dx<=radius)hits+=collect(q,l,m,radius,seen,queue);
  if(dx>=-radius)hits+=collect(q,m+1,r,radius,seen,queue);
  live[m]-=hits;return hits;
 }
};

double cross(XY a,XY b,XY c){return (b[0]-a[0])*(c[1]-a[1])-(b[1]-a[1])*(c[0]-a[0]);}
bool intersects(XY a,XY b,XY c,XY d){
 for(int k=0;k<2;k++)if(max(a[k],b[k])<min(c[k],d[k])||max(c[k],d[k])<min(a[k],b[k]))return false;
 return cross(a,b,c)*cross(a,b,d)<=0&&cross(c,d,a)*cross(c,d,b)<=0;
}
struct Region{
 vector<XY> ring;
 double low,high,buffer;
 void validate(){
  int n=ring.size();
  check(low<high&&buffer>=0&&(n==0||n>=3),"invalid clipping volume");
  double area=0;
  for(int i=0;i<n;i++){
   auto a=ring[i],b=ring[(i+1)%n];
   check(a!=b,"duplicate polygon vertex");
   area+=cross(ring[0],a,b);
   for(int j=i+2;j<n;j++)if(i||j+1<n)
    check(!intersects(a,b,ring[j],ring[(j+1)%n]),"self-intersecting footprint");
  }
  check(!n||abs(area)>1e-8,"degenerate polygon");
 }
 // 0 interior, 1 uncertainty band, 2 outside
 int classify(const P&q)const{
  double z=min(q[2]-low,high-q[2]);
  if(z< -buffer)return 2;
  bool inside=ring.empty();double edge=1e30;
  for(size_t i=0;i<ring.size();i++){
   auto a=ring[i],b=ring[(i+1)%ring.size()];
   double x=q[0]-a[0],y=q[1]-a[1],dx=b[0]-a[0],dy=b[1]-a[1];
   if((a[1]>q[1])!=(b[1]>q[1])&&x<dx*y/dy)inside=!inside;
   double t=clamp((x*dx+y*dy)/(dx*dx+dy*dy),0.,1.);
   edge=min(edge,sq(x-t*dx)+sq(y-t*dy));
  }
  if(!inside&&edge>sq(buffer))return 2;
  return z<=buffer||edge<=sq(buffer)?1:0;
 }
};
void xyz(ostream&o,const P&p){o<<'['<<p[0]<<','<<p[1]<<','<<p[2]<<']';}
#include "inspection.hpp"
struct Group{vector<int> ids;int first;};
void solve(const string& reference,const string& moving,string root,istream& cin){
 double min_mm,max_mm,radius,heat;
 int minimum,cap,n;
 Region roi;
 cin>>min_mm>>max_mm>>radius>>minimum>>cap>>heat>>roi.low>>roi.high>>roi.buffer>>n;
 check(cin&&n>=0&&n<=256&&min_mm>=0&&max_mm>=min_mm&&radius>0&&heat>0&&minimum>=1&&cap>=0&&cap<=32,"invalid parameters");
 roi.ring.resize(n);
 for(auto&v:roi.ring){cin>>v[0]>>v[1];check(bool(cin),"invalid footprint");}
 roi.validate();
 Inspection inspection;inspection.read(cin);
 bool v2=inspection.enabled();
 Cloud ref(reference),scan(moving);
 root+="/";
 vector<int> in,band,out,selected,noise,indices(ref.p.size());
 iota(indices.begin(),indices.end(),0);
 vector<double> mm(scan.p.size(),-1);
 {
  if(v2)indices.clear();
  Tree tree(ref.p,move(indices));
  for(int i=0;i<int(scan.p.size());i++){
   int c=roi.classify(scan.p[i]);
   if(c==2){out.push_back(i);continue;}
   if(c==1){band.push_back(i);continue;}
   in.push_back(i);
   if(v2)continue;
   double best=numeric_limits<double>::infinity();
   tree.nearest(scan.p[i],0,ref.p.size(),best);
   mm[i]=sqrt(best)*1000;
   if(mm[i]>=min_mm&&mm[i]<=max_mm)selected.push_back(i);
  }
 }
 if(v2){
  inspection.match(ref,scan,in,mm);
  for(int i:inspection.measured)if(abs(mm[i])>=min_mm&&abs(mm[i])<=max_mm&&
      (inspection.sign==0||mm[i]*inspection.sign>0))selected.push_back(i);
 }
 vector<char> seen(scan.p.size());
 vector<Group> groups;
 vector<vector<int>> partitions(v2?2*inspection.faces.size():1);
 for(int i:selected)partitions[v2?2*inspection.face[i]+(mm[i]<0):0].push_back(i);
 for(auto&part:partitions){
  if(part.empty())continue;
  Tree tree(scan.p,part);
  for(int id:part)if(!seen[id]){
   vector<int> q;
   tree.collect(scan.p[id],0,part.size(),radius,seen,q);
   for(size_t j=0;j<q.size();j++)tree.collect(scan.p[q[j]],0,part.size(),radius,seen,q);
   if(q.size()<size_t(minimum))noise.insert(noise.end(),q.begin(),q.end());
   else groups.push_back({move(q),id});
  }
 }
 sort(groups.begin(),groups.end(),[](const auto&a,const auto&b){
  return a.ids.size()==b.ids.size()?a.first<b.first:a.ids.size()>b.ids.size();
 });
 auto write=[&](string name,const vector<int>&ids,bool color=false){
  if(ids.empty())return;
  ofstream f(root+name,ios::binary);
  bool intensity=!scan.intensity.empty();
  f<<"VERSION 0.7\nFIELDS x y z"<<(intensity?" intensity":"")<<(color?(v2?" deviation_mm rgb face_index":" deviation_mm rgb"):"");
  for(string field:{"SIZE","TYPE","COUNT"}){
   f<<"\n"<<field;
   for(int k=0;k<3+intensity+(2+v2)*color;k++)f<<(field=="SIZE"?" 4":field=="TYPE"?" F":" 1");
  }
  f<<"\nWIDTH "<<ids.size()<<"\nHEIGHT 1\nVIEWPOINT 0 0 0 1 0 0 0\nPOINTS "<<ids.size()<<"\nDATA binary\n";
  for(int i:ids){
   auto put=[&](auto v){f.write(reinterpret_cast<const char*>(&v),4);};
   for(double x:scan.p[i])put(float(x));
   if(intensity)put(scan.intensity[i]);
   if(color){
    put(float(mm[i]));
    if(v2){
     auto fade=uint32_t(round(255*(1-min(1.,abs(mm[i])/heat))));
     put(mm[i]>=0?(0xff0000u|(fade<<8)|fade):((fade<<16)|(fade<<8)|255u));
     put(float(inspection.face[i]));
     continue;
    }
    double t=clamp(mm[i]/heat,0.,1.)*4;
    auto channel=[&](double center){return uint32_t(round(255*clamp(2-abs(t-center),0.,1.)));};
    put((channel(4)<<16)|(channel(2)<<8)|channel(0));
   }
  }
  f.close();check(bool(f),"output failure");
 };
 if(v2)write("unassociated.pcd",inspection.unknown);
 write("heatmap.pcd",v2?inspection.measured:in,true);write("selected.pcd",selected);write("noise.pcd",noise);
 write("outside.pcd",out);write("boundary.pcd",band);
 if(n||roi.low>-100000||roi.high<100000)write("interior.pcd",in);
 cout<<setprecision(12)<<"{\"reference_points\":"<<ref.p.size()<<",\"valid\":"<<scan.p.size()<<",\"skipped\":"<<scan.skipped
 <<",\"inside\":"<<in.size()<<",\"boundary\":"<<band.size()<<",\"outside\":"<<out.size()
 <<",\"selected\":"<<selected.size()<<",\"noise\":"<<noise.size()<<",\"cluster_count\":"<<groups.size();
 if(v2)inspection.summary(cout,scan,mm);
 cout<<",\"clusters\":[";
 for(int j=0;j<min<int>(groups.size(),cap);j++){
  auto&g=groups[j].ids;
  string name="cluster_"+to_string(j+1)+".pcd";
  write(name,g);
  P lo=scan.p[g[0]],hi=lo,mean{};
  double sum=0,peak=0;
  for(int i:g){
   sum+=mm[i];peak=max(peak,abs(mm[i]));
   for(int k=0;k<3;k++){
    double x=scan.p[i][k];mean[k]+=x/g.size();lo[k]=min(lo[k],x);hi[k]=max(hi[k],x);
   }
  }
  if(j)cout<<',';
  cout<<"{\"file\":\""<<name<<"\",\"points\":"<<g.size()<<",\"mean_mm\":"<<sum/g.size()<<",\"max_mm\":"<<peak<<",\"centroid_m\":";
  xyz(cout,mean);cout<<",\"min_m\":";xyz(cout,lo);cout<<",\"max_m\":";xyz(cout,hi);
  if(v2)inspection.cluster(cout,g,scan,mm);
  cout<<'}';
 }
 cout<<"]}\n";
}

int main(int argc,char**argv)try{
 if(argc==2 && string(argv[1])=="--worker"){
  string line;
  while(getline(cin,line)){
   istringstream row(line);
   string dir;
   row>>dir;
   check(dir.starts_with("/tmp/")&&dir.find("..")==string::npos,"invalid workspace");
   solve(dir+"/reference",dir+"/scan",dir,row);
   cout.flush();
  }
 }else{
  check(argc==4,"usage: deviation reference.pcd aligned.pcd output-dir < parameters");
  solve(argv[1],argv[2],argv[3],cin);
 }
 return 0;
}catch(const exception&e){cerr<<e.what()<<'\n';return 2;}
