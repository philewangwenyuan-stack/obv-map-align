set -eu
g++ -std=c++2a -O3 -DNDEBUG -fopenmp -Wall -Wextra -I/usr/include/eigen3 -I/usr/include/opencv4 main.cpp -o register3d -lopencv_imgproc -lopencv_core -ljsoncpp
