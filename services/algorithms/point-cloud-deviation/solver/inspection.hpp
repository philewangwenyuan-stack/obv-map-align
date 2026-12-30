// Finite oriented BIM patches. Coordinates in metres, signed offsets in mm.
#include <set>
#include <memory>
#include <tuple>
P sub(P a,const P&b){for(int k=0;k<3;k++)a[k]-=b[k];return a;}
P scale(P a,double t){for(auto&x:a)x*=t;return a;}
double dot(const P&a,const P&b){return inner_product(a.begin(),a.end(),b.begin(),0.);}
P unit(P a){double n=sqrt(dot(a,a));check(n>1e-8&&isfinite(n),"bad axis");return scale(a,1/n);}
P perpendicular(const P&a,const P&b){
 return {a[1]*b[2]-a[2]*b[1],a[2]*b[0]-a[0]*b[2],a[0]*b[1]-a[1]*b[0]};
}
struct Face{
 string id,kind;
 P center,n,u,v;
 double w,h;
 vector<int> measurements;
 int baseline_points=0;
 P local(const P&p)const{auto r=sub(p,center);return {dot(r,u),dot(r,v),dot(r,n)};}
 bool contains(P q)const{return abs(q[0])<=w/2+1e-6&&abs(q[1])<=h/2+1e-6;}
};
struct Inspection{
 vector<Face> faces;
 double support,reach,cell,tol,flat,plumb,fit,obstacle,ambiguity;
 int sign;
 void read(istream& in){
  string tag;if(!(in>>tag))return;
  int count;
  check(tag=="V2"&&(in>>support>>reach>>cell>>tol>>flat>>plumb>>fit>>obstacle>>ambiguity>>sign>>count)
    &&support>=.001&&support<=2&&reach>0&&reach<=10&&cell>=.001&&cell<=1
    &&tol>0&&flat>0&&plumb>0&&fit>=tol&&obstacle>tol&&ambiguity>=0&&abs(double(sign))<=1
    &&count>0&&count<=256,"invalid inspection");
  faces.resize(count);
  for(auto&f:faces){
   in>>f.id>>f.kind;
   for(P* a:{&f.center,&f.n,&f.u})for(auto&x:*a)in>>x;
   in>>f.w>>f.h;
   check(in&&f.id.size()<=96&&all_of(f.id.begin(),f.id.end(),[](unsigned char c){return isalnum(c)||string("_.:$-").find(c)!=string::npos;})
    &&(f.kind=="wall"||f.kind=="floor"||f.kind=="other")&&f.w>0&&f.h>0&&f.w<=10000&&f.h<=10000,"invalid face");
   f.n=unit(f.n);f.u=unit(f.u);
   check(abs(dot(f.n,f.u))<1e-5,"nonorthogonal axes");
   f.v=unit(perpendicular(f.n,f.u));f.u=perpendicular(f.v,f.n);
   check((f.kind!="wall"||abs(f.n[2])<.1)&&(f.kind!="floor"||f.n[2]>.9),"inconsistent face kind");
  }
 }
 bool enabled()const{return !faces.empty();}
 vector<int> face,unknown,measured;
 void match(const Cloud&ref,const Cloud&scan,const vector<int>&inside,vector<double>&mm){
  check((ref.p.size()+inside.size())*faces.size()<=120000000,"split inspection by floor");
  face.assign(scan.p.size(),-1);
  vector<double> next(scan.p.size(),1e30);
  for(int i:inside)mm[i]=1e30;
  // A projected location must have nearby reference samples on the same patch.
  for(int k=0;k<int(faces.size());k++){
   auto&f=faces[k];
   vector<int> idx;
   for(int r=0;r<int(ref.p.size());r++){
    auto q=f.local(ref.p[r]);
    if(f.contains(q)&&abs(q[2])<=min(.005,support*.5))idx.push_back(r);
   }
   if(idx.empty())continue;
   Tree tree(ref.p,move(idx));
   for(int i:inside){
    auto q=f.local(scan.p[i]);double d=q[2]*1000;
    if(!f.contains(q)||abs(q[2])>reach||abs(d)>=next[i])continue;
    double best=1e30;
    tree.nearest(sub(scan.p[i],scale(f.n,q[2])),0,tree.order.size(),best);
    if(best>sq(support))continue;
    if(abs(d)<abs(mm[i])){next[i]=abs(mm[i]);mm[i]=d;face[i]=k;}
    else next[i]=abs(d);
   }
  }
  for(int i:inside){
   if(face[i]<0||next[i]-abs(mm[i])<=ambiguity){face[i]=-1;unknown.push_back(i);continue;}
   measured.push_back(i);auto&f=faces[face[i]];f.measurements.push_back(i);
   if(abs(mm[i])<=tol)f.baseline_points++;
  }
 }
 void stats(ostream&o,const vector<int>&ids,const vector<double>&mm)const{
  if(ids.empty()){o<<"null";return;}
  vector<double>a;double sum=0,sum2=0,total=0;int pass=0;
  for(int i:ids){double d=mm[i];a.push_back(abs(d));sum+=d;sum2+=sq(d);total+=abs(d);pass+=abs(d)<=tol;}
  sort(a.begin(),a.end());double n=ids.size();
  o<<"{\"points\":"<<ids.size()<<",\"mean_signed_mm\":"<<sum/n<<",\"mae_mm\":"<<total/n
   <<",\"rmse_mm\":"<<sqrt(sum2/n)<<",\"p95_abs_mm\":"<<a[ceil(.95*n)-1]
   <<",\"p99_abs_mm\":"<<a[ceil(.99*n)-1]<<",\"max_abs_mm\":"<<a.back()
   <<",\"pass_points\":"<<pass<<",\"point_pass_rate\":"<<pass/n<<"}";
 }
 // Fit local height z=a*x+b*y+c over the near-design band. Center before solving.
 void plane(ostream&o,const Face&f,const Cloud&s,const vector<double>&mm)const{
  P avg{};int n=0;
  for(int i:f.measurements)if(abs(mm[i])<=fit){
   auto q=f.local(s.p[i]);n++;
   for(int j=0;j<3;j++)avg[j]+=q[j];
  }
  o<<",\"fit_points\":"<<n<<",\"plane\":";
  if(n<6){o<<"null";return;}
  avg=scale(avg,1./n);double xx=0,xy=0,yy=0,xz=0,yz=0,low=1e30,high=-1e30;
  for(int i:f.measurements)if(abs(mm[i])<=fit){
   auto [x,y,z]=sub(f.local(s.p[i]),avg);
   xx+=x*x;xy+=x*y;yy+=y*y;xz+=x*z;yz+=y*z;
   low=min(low,s.p[i][2]);high=max(high,s.p[i][2]);
  }
  double det=xx*yy-xy*xy;
  if(det<=1e-8*sq(xx+yy)||det<sq(.005*n)*(xx+yy)){o<<"null";return;}
  double a=(xz*yy-yz*xy)/det,b=(yz*xx-xz*xy)/det;
  P normal=unit(sub(sub(f.n,scale(f.u,a)),scale(f.v,b)));
  double lo=1e30,hi=-1e30;
  for(int i:f.measurements)if(abs(mm[i])<=fit){
   auto [x,y,z]=sub(f.local(s.p[i]),avg);
   double r=(z-a*x-b*y)*1000/sqrt(1+a*a+b*b);
   lo=min(lo,r);hi=max(hi,r);
  }
  o<<"{\"normal\":";xyz(o,normal);
  o<<",\"flatness_mm\":"<<hi-lo<<",\"flatness_pass\":"<<(hi-lo<=flat?"true":"false");
  if(f.kind=="wall"&&high-low>=.2&&abs(normal[2])<.95){
   double tilt=abs(normal[2])*1000/sqrt(1-sq(normal[2]));
   o<<",\"verticality_mm_per_m\":"<<tilt<<",\"verticality_pass\":"<<(tilt<=plumb?"true":"false")<<",\"height_m\":"<<high-low;
  }else o<<",\"verticality_mm_per_m\":null";
  o<<"}";
 }
 void summary(ostream&o,const Cloud&s,const vector<double>&mm)const{
  o<<",\"measured\":"<<measured.size()<<",\"unassociated\":"<<unknown.size()<<",\"statistics\":";
  stats(o,measured,mm);o<<",\"faces\":[";
  for(size_t k=0;k<faces.size();k++){
   auto&f=faces[k];if(k)o<<',';
   o<<"{\"face_index\":"<<k<<",\"component_id\":\""<<f.id<<"\",\"kind\":\""<<f.kind<<"\",\"statistics\":";
   stats(o,f.measurements,mm);plane(o,f,s,mm);o<<"}";
  }
  o<<"]";
 }
 void cluster(ostream&o,const vector<int>&ids,const Cloud&s,const vector<double>&mm)const{
  int index=face[ids.front()];auto&f=faces[index];
  vector<tuple<int,int,double>> grid;
  for(int i:ids){
   auto q=f.local(s.p[i]);
   auto bin=[&](double x,double w){return clamp(int(floor((x+w/2)/cell+1e-6)),0,int(ceil(w/cell))-1);};
   grid.emplace_back(bin(q[0],f.w),bin(q[1],f.h),mm[i]);
  }
  sort(grid.begin(),grid.end());
  double area=0,volume=0;size_t cells=0;
  for(size_t j=0;j<grid.size();){
   auto [x,y,d]=grid[j];size_t end=j+1;
   while(end<grid.size()&&get<0>(grid[end])==x&&get<1>(grid[end])==y)d+=get<2>(grid[end++]);
   double da=min(cell,f.w-x*cell)*min(cell,f.h-y*cell);
   area+=da;volume+=da*d/(end-j)/1000;j=end;cells++;
  }
  double depth=volume/area*1000;
  // Reject blanket wall offsets: an isolated bulge needs evidence of a
  // nominal wall too. Thresholds are supplied by the project, not a code.
  string label="unclassified";
  bool baseline=f.baseline_points>=6;
  double fraction=double(ids.size())/f.measurements.size();
  if(depth < -tol)label="recess_candidate";
  else if(depth>=obstacle&&cells>=2&&baseline&&fraction<.5)label="obstacle_candidate";
  else if(depth>tol&&depth<obstacle&&f.kind=="wall"&&cells>=3&&baseline&&fraction<.5)label="formwork_bulge_candidate";
  o<<",\"component_id\":\""<<f.id<<"\",\"face_index\":"<<index<<",\"projected_area_m2\":"<<area
   <<",\"signed_volume_m3\":"<<volume<<",\"volume_m3\":"<<abs(volume)<<",\"occupied_cells\":"<<cells
   <<",\"nominal_support_points\":"<<f.baseline_points<<",\"face_point_fraction\":"<<fraction<<",\"mean_cell_depth_mm\":"<<depth
   <<",\"classification\":\""<<label<<"\",\"review_required\":true,\"statistics\":";
  stats(o,ids,mm);
 }
};
