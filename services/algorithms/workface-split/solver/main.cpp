#include "../../planning/worker.hpp"
#include <geos_c.h>
#include <memory>

namespace {
using Geo = const GEOSGeometry *;
using Geometry = unique_ptr<GEOSGeometry, decltype(&GEOSGeom_destroy)>;
Geometry own(GEOSGeometry *g) {
    check(g != nullptr, "geometry operation failed");
    return Geometry(g, GEOSGeom_destroy);
}
struct Frame {
    Point origin;
    double c, s;
    Point local(Point p) const {
        double x = p[0] - origin[0], y = p[1] - origin[1];
        return {x * c + y * s, y * c - x * s};
    }
    Point world(Point p) const {
        return {origin[0] + c * p[0] - s * p[1], origin[1] + s * p[0] + c * p[1]};
    }
};
Geometry shape(vector<Point> pts, bool polygon = true) {
    if (polygon && pts.front() != pts.back())
        pts.push_back(pts.front());
    auto seq = GEOSCoordSeq_create(pts.size(), 2);
    for (size_t i = 0; i < pts.size(); ++i) {
        GEOSCoordSeq_setX(seq, i, pts[i][0]);
        GEOSCoordSeq_setY(seq, i, pts[i][1]);
    }
    if (!polygon)
        return own(GEOSGeom_createLineString(seq));
    auto ring = own(GEOSGeom_createLinearRing(seq));
    auto p = own(GEOSGeom_createPolygon(ring.release(), nullptr, 0));
    check(GEOSisValid(p.get()) == 1, "invalid polygon");
    return p;
}
double area(Geo g) {
    double a;
    check(GEOSArea(g, &a) == 1, "invalid area");
    return a;
}
vector<Point> coords(Geo g) {
    auto seq = GEOSGeom_getCoordSeq(g);
    unsigned n = 0;
    check(seq && GEOSCoordSeq_getSize(seq, &n), "missing coordinates");
    vector<Point> out(n);
    for (unsigned i = 0; i < n; ++i) {
        GEOSCoordSeq_getX(seq, i, &out[i][0]);
        GEOSCoordSeq_getY(seq, i, &out[i][1]);
    }
    return out;
}
void parts(Geo g, int type, vector<Geo> &out) {
    if (GEOSisEmpty(g))
        return;
    auto id = GEOSGeomTypeId(g);
    if (id == type)
        out.push_back(g);
    else if (id >= GEOS_MULTIPOINT)
        for (int i = 0; i < GEOSGetNumGeometries(g); ++i)
            parts(GEOSGetGeometryN(g, i), type, out);
}
struct Group {
    Geometry geom = own(GEOSGeom_createEmptyPolygon());
    double size = 0;
    J lines = J::array(), patches = J::array();
    double length = 0, travel = 0;
    Point entry{}, exit{};
};
} // namespace
J solve(const J &r) {
    struct Scope {
        Scope() { initGEOS(nullptr, nullptr); }
        ~Scope() { finishGEOS(); }
    } scope;
    auto id = key(r.at("surface_id"));
    check(id.size() <= 96, "surface_id too long");
    double width = number(r.value("width_m", 0.8), 0.01, 100);
    double step = width * (1 - number(r.value("overlap", 0.1), 0, 0.95));
    double cap = number(r.value("max_area_m2", 100.), 0.01, 1e7);
    double target = number(r.value("target_area_m2", cap), 0.01, cap);
    double wall = number(r.value("wall_clearance_m", 0.05), 0, 100);
    double margin = number(r.value("obstacle_clearance_m", 0.), 0, 100);
    double angle = number(r.value("angle_deg", 0.), -360, 360) * acos(-1.) / 180;
    Frame f{point(r.at("polygon").at(0)), cos(angle), sin(angle)};
    size_t vertices = 0;
    auto polygon = [&](const J &ring) {
        check(ring.is_array() && ring.size() >= 3 && (vertices += ring.size()) <= 4096,
              "invalid polygon size");
        vector<Point> p;
        for (auto &v : ring)
            p.push_back(f.local(point(v)));
        return shape(p);
    };
    auto surface = polygon(r.at("polygon"));
    auto free = own(GEOSBuffer(surface.get(), -wall, 16));
    auto obstacles = r.value("obstacles", J::array());
    check(obstacles.is_array() && obstacles.size() <= 256, "too many obstacles");
    for (auto &obs : obstacles) {
        auto p = polygon(obs);
        // Circumscribe the requested clearance at round joins.
        auto expanded = own(GEOSBuffer(p.get(), margin / cos(acos(-1.) / 64), 16));
        free = own(GEOSDifference(free.get(), expanded.get()));
    }
    double valid = area(free.get());
    check(valid > 1e-7, "empty usable area");
    stage("clipping");
    vector<Geo> components;
    parts(free.get(), GEOS_POLYGON, components);
    J orders = J::array(), geometry = J::object();
    size_t cells = 0, patches = 0, outpoints = 0;
    double total = 0;
    for (size_t k = 0; k < components.size(); ++k) {
        Geo component = components[k];
        auto border = coords(GEOSGetExteriorRing(component));
        auto lo = border.front(), hi = lo;
        for (auto p : border)
            for (int d : {0, 1}) {
                lo[d] = min(lo[d], p[d]);
                hi[d] = max(hi[d], p[d]);
            }
        // Bound each cell by area even for a single very long strip.
        double row_count = ceil((hi[1] - lo[1]) / step - 1e-10);
        check(row_count > 0 && row_count <= 8192, "too many strips");
        int rows = int(row_count);
        double dy = (hi[1] - lo[1]) / rows;
        double count = ceil((hi[0] - lo[0]) * dy / target - 1e-10);
        check(count <= 8192, "too many columns");
        int cols = max(1, int(count));
        check((cells += size_t(rows) * cols) <= 8192, "too many scan cells");
        double dx = (hi[0] - lo[0]) / cols;
        Group group;
        auto flush = [&]() {
            if (group.lines.empty())
                return;
            check(orders.size() < 1024, "too many work units");
            string name = id + "-" + to_string(orders.size() + 1);
            orders.push_back({{"id", name},
                              {"area_m2", group.size},
                              {"entry", group.entry},
                              {"exit", group.exit},
                              {"grind_m", group.length},
                              {"transition_m", group.travel},
                              {"turns", group.lines.size() - 1}});
            geometry[name] = {
                {"component", k + 1}, {"patches", move(group.patches)}, {"segments", move(group.lines)}};
            total += group.size;
            group = Group{};
        };
        for (int col = 0; col < cols; ++col)
            for (int row = 0; row < rows; ++row) {
                // Evaluate both sides of each shared edge identically to avoid microscopic gaps.
                double x = lo[0] + col * dx, y = lo[1] + row * dy;
                double right = col + 1 == cols ? hi[0] : lo[0] + (col + 1) * dx;
                double top = row + 1 == rows ? hi[1] : lo[1] + (row + 1) * dy;
                auto box = shape({{x, y}, {right, y}, {right, top}, {x, top}});
                auto cut = own(GEOSIntersection(component, box.get()));
                vector<Geo> pieces;
                parts(cut.get(), GEOS_POLYGON, pieces);
                for (auto piece : pieces) {
                    double a = area(piece);
                    if (a <= 1e-10)
                        continue;
                    check(++patches <= 8192 && a <= cap + 1e-8, "scan limit exceeded");
                    if (!group.lines.empty()) {
                        auto joint = own(GEOSIntersection(group.geom.get(), piece));
                        double length = 0;
                        check(GEOSLength(joint.get(), &length), "invalid boundary");
                        if (group.size + a > target + 1e-9 || length < 1e-7)
                            flush();
                    }
                    auto world_ring = [&](Geo ring) {
                        auto points = coords(ring);
                        check((outpoints += points.size()) <= 60000, "geometry output limit");
                        for (auto &p : points)
                            p = f.world(p);
                        return points;
                    };
                    J rings = J::array({world_ring(GEOSGetExteriorRing(piece))});
                    for (int i = 0; i < GEOSGetNumInteriorRings(piece); ++i)
                        rings.push_back(world_ring(GEOSGetInteriorRingN(piece, i)));
                    group.patches.push_back(move(rings));
                    group.geom = own(GEOSUnion(group.geom.get(), piece));
                    group.size += a;
                    // Keep every disjoint scan interval, never bridge a hole as grinding.
                    auto scan = [&](double h) {
                        auto line = shape({{x - 1, h}, {x + dx + 1, h}}, false);
                        return own(GEOSIntersection(piece, line.get()));
                    };
                    auto lines = scan(y + dy / 2);
                    vector<Geo> spans;
                    parts(lines.get(), GEOS_LINESTRING, spans);
                    if (spans.empty()) {
                        auto interior = own(GEOSPointOnSurface(piece));
                        lines = scan(coords(interior.get()).front()[1]);
                        parts(lines.get(), GEOS_LINESTRING, spans);
                    }
                    check(!spans.empty(), "missing scan interval");
                    if (row % 2)
                        reverse(spans.begin(), spans.end());
                    for (auto span : spans) {
                        auto points = coords(span);
                        auto p = f.world(points.front()), q = f.world(points.back());
                        if (row % 2)
                            swap(p, q);
                        if (group.lines.empty())
                            group.entry = p;
                        else
                            group.travel += hypot(group.exit[0] - p[0], group.exit[1] - p[1]);
                        group.exit = q;
                        group.length += hypot(q[0] - p[0], q[1] - p[1]);
                        group.lines.push_back({p, q});
                    }
                }
            }
        flush();
    }
    stage("checking");
    check(!orders.empty() && abs(total - valid) <= max(1e-7, valid * 1e-8), "area conservation failed");
    return {{"orders", orders},
            {"geometry", geometry},
            {"valid_area_m2", valid},
            {"components", components.size()},
            {"requires_path_check", true}};
}
