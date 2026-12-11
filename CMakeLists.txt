cmake_minimum_required(VERSION 3.16)
project(obv_map_align LANGUAGES CXX)

find_package(OpenCV 4 REQUIRED COMPONENTS core imgproc imgcodecs)
find_package(yaml-cpp CONFIG REQUIRED)
add_executable(obv-map-align
    solver/src/main.cpp
    solver/src/registration.cpp
    solver/src/landmarks.cpp
)
target_compile_features(obv-map-align PRIVATE cxx_std_20)
set_target_properties(obv-map-align PROPERTIES CXX_EXTENSIONS OFF)
target_include_directories(obv-map-align PRIVATE ${OpenCV_INCLUDE_DIRS})
target_link_libraries(obv-map-align PRIVATE ${OpenCV_LIBS})
if(TARGET yaml-cpp::yaml-cpp)
    target_link_libraries(obv-map-align PRIVATE yaml-cpp::yaml-cpp)
else()
    target_link_libraries(obv-map-align PRIVATE yaml-cpp)
endif()
if(MSVC)
    target_compile_options(obv-map-align PRIVATE /W4 /permissive-)
else()
    target_compile_options(obv-map-align PRIVATE -Wall -Wextra -Wpedantic)
endif()
