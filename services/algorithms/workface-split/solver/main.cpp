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
// Contiguous intervals preserve the scan direction. A cut is mandatory across
// disconnected patches or seams too narrow for the requested passage.
struct Cell {
    Group data;
    bool cut, narrow;
};
double distanceXY(Point a, Point b) { return hypot(a[0] - b[0], a[1] - b[1]); }
struct Policy {
    double target, cap, minimum, passage, strip;
};
vector<size_t> partitionCells(const vector<Cell> &cells, const Policy &p) {
    const size_t n = cells.size();
    vector<double> cost(n + 1, INFINITY);
    vector<size_t> prev(n + 1);
    cost[0] = 0;
    for (size_t end = 1; end <= n; ++end) {
        double sum = 0;
        for (size_t i = end; i > 0;) {
            const auto &c = cells[--i];
            sum += c.data.size;
            if (sum > p.cap + 1e-9)
                break;
            double diff = abs(sum / p.target - 1);
            // Penalize fragments and deviation outside the preferred ±15% band.
            double score = cost[i] + diff * diff + max(0., diff - .15);
            if (sum < p.minimum - 1e-9 || sum < .2 * p.target - 1e-9)
                score += 4;
            if (score < cost[end]) {
                cost[end] = score;
                prev[end] = i;
            }
            if (c.cut)
                break;
        }
        check(isfinite(cost[end]), "cannot partition within area limit");
    }
    vector<size_t> ends;
    for (size_t i = n; i; i = prev[i])
        ends.push_back(i);
    reverse(ends.begin(), ends.end());
    return ends;
}
bool narrowShape(Geo g, double width) {
    if (width <= 0)
        return false;
    auto inset = own(GEOSBuffer(g, -width / 2 * (1 - 1e-7), 8));
    vector<Geo> islands;
    parts(inset.get(), GEOS_POLYGON, islands);
    return islands.size() != 1;
}
void emitV2(vector<Cell> &cells, const Policy &p, const string &id, size_t component, bool narrow,
            J &orders, J &geometry, J &review, double &total) {
    size_t begin = 0;
    for (auto end : partitionCells(cells, p)) {
        check(orders.size() < 1024, "too many work units");
        auto name = id + "-" + to_string(orders.size() + 1);
        Group out;
        bool shortLine = false, tight = narrow;
        for (; begin < end; begin++) {
            auto &cell = cells[begin];
            tight |= cell.narrow;
            auto &g = cell.data;
            out.size += g.size;
            out.patches.push_back(move(g.patches[0]));
            for (auto &line : g.lines) {
                auto start = line[0].get<Point>(), finish = line[1].get<Point>();
                if (out.lines.empty())
                    out.entry = start;
                else
                    out.travel += distanceXY(out.exit, start);
                double length = distanceXY(start, finish);
                shortLine |= length + 1e-9 < p.strip;
                out.exit = finish;
                out.length += length;
                out.lines.push_back(move(line));
            }
        }
        if (out.size + 1e-9 < p.minimum)
            review[name].push_back("SMALL_AREA");
        if (shortLine)
            review[name].push_back("SHORT_STRIP");
        if (tight)
            review[name].push_back("NARROW_PASSAGE");
        total += out.size;
        orders.push_back({{"id", name},
                          {"area_m2", out.size},
                          {"entry", out.entry},
                          {"exit", out.exit},
                          {"grind_m", out.length},
                          {"transition_m", out.travel},
                          {"turns", out.lines.size() - 1}});
        geometry[name] = {{"component", component},
                          {"patches", move(out.patches)},
                          {"segments", move(out.lines)}};
    }
}
J scanPlan(const J &r, bool v2) {
    auto id = key(r.at("surface_id"));
    check(id.size() <= 96, "surface_id too long");
    double width = number(r.value("width_m", 0.8), 0.01, 100);
    double step = width * (1 - number(r.value("overlap", 0.1), 0, 0.95));
    double cap = number(r.value("max_area_m2", 100.), 0.01, 1e7);
    double target = number(r.value("target_area_m2", cap), 0.01, cap);
    Policy policy{target, cap, number(r.value("min_area_m2", .2 * target), 0, target),
                  number(r.value("min_passage_width_m", 0.)),
                  number(r.value("min_strip_length_m", 0.))};
    J review = J::object();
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
    if (!v2)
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
        double rowArea = (hi[0] - lo[0]) * dy;
        double count = ceil(rowArea / target - 1e-10);
        if (v2)
            count = max(ceil(rowArea / cap - 1e-10), round(rowArea / target));
        check(count <= 8192, "too many columns");
        int cols = max(1, int(count));
        check((cells += size_t(rows) * cols) <= 8192, "too many scan cells");
        double dx = (hi[0] - lo[0]) / cols;
        vector<Cell> atoms;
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
            geometry[name] = {{"component", k + 1},
                              {"patches", move(group.patches)},
                              {"segments", move(group.lines)}};
            total += group.size;
            group = Group{};
        };
        for (int col = 0; col < cols; ++col)
            for (int row = 0; row < rows; ++row) {
                // Evaluate both sides of each shared edge identically to avoid
                // microscopic gaps.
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
                    bool cut = atoms.empty(), narrow = false;
                    if (v2 && !atoms.empty()) {
                        auto joint = own(GEOSIntersection(atoms.back().data.geom.get(), piece));
                        vector<Geo> edges;
                        parts(joint.get(), GEOS_LINESTRING, edges);
                        double longest = 0;
                        for (auto e : edges) {
                            double len = 0;
                            check(GEOSLength(e, &len), "invalid boundary");
                            longest = max(longest, len);
                        }
                        narrow = longest > 1e-7 && longest + 1e-9 < policy.passage;
                        if (narrow)
                            atoms.back().narrow = true;
                        cut = narrow || longest < 1e-7;
                    }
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
                    group.geom =
                        own(v2 ? GEOSGeom_clone(piece) : GEOSUnion(group.geom.get(), piece));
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
                    if (v2) {
                        atoms.push_back({move(group), cut, narrow});
                        group = Group{};
                    }
                }
            }
        if (v2)
            emitV2(atoms, policy, id, k + 1, narrowShape(component, policy.passage), orders,
                   geometry, review, total);
        else
            flush();
    }
    if (!v2)
        stage("checking");
    check(!orders.empty() && abs(total - valid) <= max(1e-7, valid * 1e-8),
          "area conservation failed");
    J result = {{"orders", move(orders)},
                {"geometry", move(geometry)},
                {"valid_area_m2", valid},
                {"components", components.size()},
                {"requires_path_check", true}};
    if (v2) {
        J unchecked = J::array();
        if (!policy.passage)
            unchecked.push_back("passage");
        if (!policy.strip)
            unchecked.push_back("strip");
        result["selected_angle_deg"] = r.at("angle_deg");
        result["needs_review"] = !unchecked.empty() || !review.empty();
        result["unchecked"] = unchecked;
        result["review"] = move(review);
    }
    return result;
}

double longEdge(const J &polygon) {
    double longest = -1, angle = 0;
    auto prev = point(polygon.back());
    for (auto &v : polygon) {
        auto cur = point(v);
        double d = distanceXY(prev, cur);
        if (d > longest) {
            longest = d;
            angle = atan2(cur[1] - prev[1], cur[0] - prev[0]) * 180 / acos(-1.);
        }
        prev = cur;
    }
    return fmod(angle + 180., 180.);
}

J solveV2(J r) {
    static const set<string> allowed = {"surface_id",
                                        "polygon",
                                        "obstacles",
                                        "width_m",
                                        "overlap",
                                        "wall_clearance_m",
                                        "obstacle_clearance_m",
                                        "angle_deg",
                                        "direction_mode",
                                        "target_area_m2",
                                        "max_area_m2",
                                        "min_area_m2",
                                        "min_passage_width_m",
                                        "min_strip_length_m"};
    check(r.is_object(), "expected split request");
    for (auto it = r.begin(); it != r.end(); ++it)
        check(allowed.count(it.key()) && !it.value().is_null(), "unknown or null field");
    auto &poly = r.at("polygon");
    check(poly.is_array() && poly.size() >= 3 && poly.size() <= 4096, "invalid polygon");
    double width = number(r.at("width_m"), .01, 100);
    double target = number(r.at("target_area_m2"), .01, number(r.at("max_area_m2"), .01, 1e7));
    for (auto field : {"min_area_m2", "min_passage_width_m", "min_strip_length_m"})
        if (r.contains(field))
            check(number(r.at(field)) > 0, "expected positive minimum");
    if (r.contains("obstacles") && !r["obstacles"].empty())
        check(r.contains("obstacle_clearance_m"), "obstacle clearance required");
    string mode = r.value("direction_mode", "AUTO");
    check(mode == "FIXED" || mode == "AUTO" || mode == "LONG_EDGE", "invalid direction mode");
    check((mode == "FIXED") == r.contains("angle_deg"), "angle required only for FIXED");
    double edge = longEdge(poly);
    vector<double> angles;
    if (mode == "FIXED")
        angles = {number(r.at("angle_deg"), -360, 360)};
    else if (mode == "LONG_EDGE")
        angles = {edge};
    else {
        angles = {0, 90};
        if (abs(remainder(edge, 90.)) > 1e-8) {
            angles.push_back(edge);
            angles.push_back(fmod(edge + 90, 180));
        }
    }
    stage("clipping");
    J best;
    double bestCost = INFINITY;
    string failure;
    for (double angle : angles) {
        r["angle_deg"] = angle;
        try {
            auto result = scanPlan(r, true);
            // Distance proxy: straight travel plus one tool width per turn.
            double score = 0;
            for (auto &o : result["orders"]) {
                double delta = o["area_m2"].get<double>() / target - 1;
                score += o["grind_m"].get<double>() + o["transition_m"].get<double>() +
                         width * (o["turns"].get<double>() + 1 + delta * delta);
            }
            if (score < bestCost) {
                bestCost = score;
                best = move(result);
            }
        } catch (const invalid_argument &e) {
            failure = e.what();
        }
    }
    check(!best.is_null(), failure);
    stage("checking");
    return best;
}
} // namespace
J solve(const J &r) {
    struct Scope {
        Scope() { initGEOS(nullptr, nullptr); }
        ~Scope() { finishGEOS(); }
    } scope;
    if (r.contains("split_v2"))
        return solveV2(r.at("split_v2"));
    return scanPlan(r, false);
}
