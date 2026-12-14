#pragma once
#include <algorithm>
#include <cmath>
#include <iostream>
#include <nlohmann/json.hpp>
#include <set>
#include <stdexcept>
using J = nlohmann::json;
using namespace std;
inline void check(bool ok, const string &msg) {
    if (!ok)
        throw invalid_argument(msg);
}
inline double number(const J &j, double lo = 0, double hi = 1e9) {
    check(j.is_number() && j >= lo && j <= hi, "number outside supported range");
    return j.get<double>();
}
inline string key(const J &j) {
    check(j.is_string(), "expected identifier");
    auto s = j.get<string>();
    check(!s.empty() && s.size() <= 128 && s.find_first_not_of(" \r\n\t") != string::npos,
          "invalid identifier");
    return s;
}
using Point = array<double, 2>;
inline Point point(const J &j) {
    check(j.is_array() && j.size() == 2, "expected XY");
    return {number(j[0], -1e8, 1e8), number(j[1], -1e8, 1e8)};
}
inline bool worker = false;
inline void stage(const char *s) {
    if (worker)
        cout << s << endl;
}
J solve(const J &);
int main(int argc, char **argv) {
    worker = argc == 2 && string(argv[1]) == "--worker";
    do {
        string line;
        try {
            if (worker && !getline(cin, line))
                break;
            auto input = worker ? J::parse(line) : J::parse(cin);
            auto result = solve(input);
            auto body = result.dump();
            check(body.size() <= 8 * 1024 * 1024, "result too large; split the request");
            cout << body << endl;
        } catch (const exception &e) {
            cout << J{{"error", dynamic_cast<const invalid_argument *>(&e)
                                    ? e.what()
                                    : "invalid request or geometry"}}
                        .dump()
                 << endl;
            if (!worker)
                return 2;
        }
    } while (worker);
}
