#include <hdm/index.hpp>
#include <cstring>
#include <iostream>
using namespace hdm;

namespace {
double number(const char* s){
    size_t pos;
    double v=std::stod(s,&pos);
    require(pos==strlen(s) && std::isfinite(v));
    return v;
}
}
int main(int argc,char** argv) try {
    if(argc==5 && std::string(argv[1])=="build"){
        double edge=number(argv[4]);
        require(edge>=4 && edge<=64 && edge==std::floor(edge));
        build(argv[2],argv[3],int(edge));
    } else {
        require(argc==10 && std::string(argv[1])=="query");
        double l=number(argv[3]);
        require(l>=0 && l<=3 && std::floor(l)==l);
        Box roi;
        for(int i=0;i<3;i++){
            roi.low[i]=number(argv[4+i]); roi.high[i]=number(argv[7+i]);
            require(roi.low[i]<roi.high[i]);
        }
        query(argv[2],int(l),roi,".");
    }
    return 0;
} catch(const std::invalid_argument&){return 2;}
  catch(const std::out_of_range&){return 2;}
  catch(const std::length_error&){return 3;}
  catch(const std::exception& e){std::cerr<<e.what()<<'\n';return 1;}
