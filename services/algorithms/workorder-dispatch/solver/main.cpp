#include "../../planning/worker.hpp"
#include <functional>
#include <map>

namespace {
struct Job {
    string id, status, owner;
    double area, grind, travel, turn;
    Point entry, exit;
    bool locked;
};
struct Robot {
    string id;
    bool available;
    double capacity, speed, travel, angular, ready;
    Point pose;
    vector<int> queue;
};
struct State {
    double left, time;
    Point pose;
};
void append(State &s, const Job &j, const Robot &r) {
    s.left -= j.area;
    s.time += j.grind / r.speed +
              (hypot(s.pose[0] - j.entry[0], s.pose[1] - j.entry[1]) + j.travel) / r.travel +
              j.turn * acos(-1.) / r.angular;
    s.pose = j.exit;
}
} // namespace
J solve(const J &in) {
    const string version = key(in.at("plan_version"));
    string mode = in.value("mode", "INCREMENTAL");
    bool global = mode == "GLOBAL_REPLAN", local = mode == "LOCAL_REBALANCE";
    double freeze = number(in.value("freeze_s", 600.));
    double cooldown = number(in.value("cooldown_s", 300.));
    bool cooling = number(in.value("since_rebalance_s", 1e9)) < cooldown;
    double fraction = number(in.value("max_transfer_ratio", 0.2), 0, 1);
    check(global || local || mode == "INCREMENTAL", "invalid mode");
    const auto &robots = in.at("robots");
    const auto &orders = in.at("orders");
    check(robots.is_array() && !robots.empty() && robots.size() <= 64 && orders.is_array() &&
              !orders.empty() && orders.size() <= 1024,
          "invalid fleet or orders");
    vector<Robot> fleet;
    map<string, int> index;
    for (auto &r : robots) {
        auto id = key(r.at("id"));
        check(index.emplace(id, fleet.size()).second, "duplicate robot");
        string state = r.value("status", "AVAILABLE");
        check(state == "AVAILABLE" || state == "OFFLINE" || state == "BUSY", "invalid robot status");
        auto caps = r.at("capabilities");
        check(caps.is_array() && caps.size() <= 64, "capabilities required");
        for (auto &cap : caps)
            key(cap);
        fleet.push_back({id,
                         state == "AVAILABLE" && find(caps.begin(), caps.end(), "grind") != caps.end(),
                         number(r.at("remaining_area_m2")),
                         number(r.at("grind_mps"), 0.001, 100),
                         number(r.at("travel_mps"), 0.001, 100),
                         number(r.at("turn_rad_s"), 0.001, 100),
                         number(r.value("ready_s", 0.)),
                         point(r.at("pose")),
                         {}});
    }
    vector<Job> jobs;
    vector<int> pool;
    set<string> seen;
    J held = J::array(), alerts = J::array();
    int movable = 0;
    // Order in the snapshot is the current per-robot execution order.
    for (auto &o : orders) {
        string id = key(o.at("id")), status = o.value("status", "PENDING"),
               owner = o.value("robot_id", "");
        check(seen.insert(id).second, "duplicate order");
        bool released = status == "RELEASED", pending = status == "PENDING";
        bool locked = o.value("locked", false);
        if (status == "ASSIGNED" && o.contains("planned_start_s"))
            locked = locked || number(o.at("planned_start_s")) <= freeze;
        check(pending || released || status == "ASSIGNED" || status == "DISPATCHED" ||
                  status == "RUNNING" || status == "COMPLETED" || status == "INTERRUPTED",
              "invalid order status");
        check(pending ? owner.empty() && !locked : index.count(owner) == 1, "invalid owner");
        if (released)
            check(!locked && o.value("revoke_confirmed", false),
                  "release requires confirmed revocation");
        if (status == "COMPLETED" || status == "INTERRUPTED") {
            held.push_back(id);
            if (status == "INTERRUPTED")
                alerts.push_back({{"id", id}, {"reason", "CONFIRM_REMAINING_WORK"}});
            continue;
        }
        int n = jobs.size();
        jobs.push_back({id, status, owner, number(o.at("area_m2"), 1e-12),
                        number(o.at("grind_m"), 1e-12), number(o.value("transition_m", 0.)),
                        number(o.value("turns", 0), 0, 100000), point(o.at("entry")),
                        point(o.at("exit")), locked});
        if (pending || released)
            pool.push_back(n);
        else {
            auto &q = fleet[index.at(owner)].queue;
            check(status != "RUNNING" || q.empty(), "running order must be first");
            q.push_back(n);
        }
    }
    // Freeze the whole prefix through the last protected job, including its positions.
    vector<State> state;
    for (auto &r : fleet) {
        size_t frozen = 0;
        for (size_t i = 0; i < r.queue.size(); ++i) {
            auto &j = jobs[r.queue[i]];
            if (j.status != "ASSIGNED" || j.locked)
                frozen = i + 1;
        }
        if (r.available)
            movable += r.queue.size() - frozen;
        if (global && r.available) {
            pool.insert(pool.end(), r.queue.begin() + frozen, r.queue.end());
            r.queue.resize(frozen);
        }
        State s{r.capacity, r.ready, r.pose};
        for (int n : r.queue)
            append(s, jobs[n], r);
        check(s.left >= -1e-8, "existing plan exceeds remaining capacity");
        if (!r.available && !r.queue.empty())
            alerts.push_back({{"robot_id", r.id}, {"reason", "OWNER_UNAVAILABLE"}});
        state.push_back(s);
    }
    stage("assigning");
    auto fits = [&](int i, int n) {
        return fleet[i].available && state[i].left + 1e-9 >= jobs[n].area &&
               !(jobs[n].status == "RELEASED" && fleet[i].id == jobs[n].owner);
    };
    map<int, int> count;
    for (int n : pool)
        for (size_t i = 0; i < fleet.size(); ++i)
            count[n] += fits(i, n);
    sort(pool.begin(), pool.end(), [&](int a, int b) {
        return make_tuple(count.at(a), -jobs[a].area, jobs[a].id) <
               make_tuple(count.at(b), -jobs[b].area, jobs[b].id);
    });
    auto options = [&](int n) {
        vector<tuple<double, double, int>> out;
        for (size_t i = 0; i < fleet.size(); ++i)
            if (fits(i, n)) {
                auto s = state[i];
                append(s, jobs[n], fleet[i]);
                out.emplace_back(s.time, s.left, i);
            }
        sort(out.begin(), out.end());
        return out;
    };
    auto base = state;
    vector<int> best(pool.size(), -1);
    double assigned = 0, total = 0;
    for (size_t p = 0; p < pool.size(); ++p) {
        int n = pool[p];
        total += jobs[n].area;
        auto opts = options(n);
        if (opts.empty())
            continue;
        int i = get<2>(opts.front());
        best[p] = i;
        append(state[i], jobs[n], fleet[i]);
        assigned += jobs[n].area;
    }
    // A replan may never discard a previously assigned job. Fall back to the
    // previous queues if a feasible complete replacement was not found.
    state = base;
    int budget = 50000;
    if (assigned + 1e-9 < total && pool.size() <= 24) {
        vector<int> trial(pool.size(), -1);
        function<void(size_t, double, double)> repair = [&](size_t p, double done, double rest) {
            if (budget-- <= 0 || done + rest <= assigned + 1e-9)
                return;
            if (p == pool.size()) {
                best = trial;
                assigned = done;
                return;
            }
            int n = pool[p];
            for (auto option : options(n)) {
                int i = get<2>(option);
                auto old = state[i];
                trial[p] = i;
                append(state[i], jobs[n], fleet[i]);
                repair(p + 1, done + jobs[n].area, rest - jobs[n].area);
                state[i] = old;
                if (assigned + 1e-9 >= total || budget <= 0)
                    return;
            }
            trial[p] = -1;
            repair(p + 1, done, rest - jobs[n].area);
        };
        repair(0, 0, total);
    }
    J missing = J::array();
    for (size_t p = 0; p < pool.size(); ++p) {
        int n = pool[p], i = best[p];
        if (i < 0) {
            if (global) {
                J fallback = in;
                fallback["mode"] = "INCREMENTAL";
                auto result = solve(fallback);
                result["fallback"] = "GLOBAL_INCOMPLETE";
                return result;
            }
            missing.push_back({{"id", jobs[n].id},
                               {"reason", count.at(n) ? "CAPACITY_CONFLICT" : "NO_ELIGIBLE_ROBOT"}});
        } else {
            fleet[i].queue.push_back(n);
            append(state[i], jobs[n], fleet[i]);
        }
    }
    stage("checking");
    auto makespan = [&]() {
        double t = 0;
        for (size_t i = 0; i < fleet.size(); ++i)
            if (!fleet[i].queue.empty())
                t = max(t, state[i].time);
        return t;
    };
    double gain = number(in.value("min_gain_s", 300.), 0, 1e8);
    double ratio = number(in.value("min_gain_ratio", 0.05), 0, 1);
    int limit = min(int(number(in.value("max_transfers", 1), 0, 64)), int(ceil(movable * fraction)));
    if (cooling)
        limit = 0;
    if (local)
        for (int pass = 0; pass < min(limit, movable); ++pass) {
            double before = makespan(), bestTime = before;
            int from = -1, to = -1;
            State source{}, dest{};
            for (size_t i = 0; i < fleet.size(); ++i) {
                auto &r = fleet[i];
                if (!r.available || r.queue.empty() || state[i].time < before)
                    continue;
                int n = r.queue.back();
                auto &j = jobs[n];
                if (j.status != "ASSIGNED" || j.locked || j.owner != r.id)
                    continue;
                State shortened{r.capacity, r.ready, r.pose};
                for (int m : r.queue)
                    if (m != n)
                        append(shortened, jobs[m], r);
                for (size_t k = 0; k < fleet.size(); ++k)
                    if (k != i && fits(k, n)) {
                        State extended = state[k];
                        append(extended, j, fleet[k]);
                        double t = max(r.queue.size() == 1 ? 0.0 : shortened.time, extended.time);
                        for (size_t l = 0; l < fleet.size(); ++l)
                            if (l != i && l != k && !fleet[l].queue.empty())
                                t = max(t, state[l].time);
                        if (t < bestTime && before - t >= max(gain, before * ratio)) {
                            bestTime = t;
                            from = i;
                            to = k;
                            source = shortened;
                            dest = extended;
                        }
                    }
            }
            if (from < 0)
                break;
            fleet[to].queue.push_back(fleet[from].queue.back());
            fleet[from].queue.pop_back();
            state[from] = source;
            state[to] = dest;
        }
    J queues = J::array(), changes = J::array();
    for (auto &r : fleet) {
        State s{r.capacity, r.ready, r.pose};
        J sequence = J::array();
        for (int n : r.queue) {
            auto &j = jobs[n];
            double start = s.time;
            append(s, j, r);
            sequence.push_back({{"id", j.id}, {"start_s", start}, {"finish_s", s.time}});
            if (j.owner != r.id)
                changes.push_back({{"id", j.id}, {"from", j.owner}, {"to", r.id}});
        }
        queues.push_back(
            {{"robot_id", r.id}, {"sequence", sequence}, {"remaining_area_m2", max(0., s.left)}});
    }
    return {{"plan_version", version},
            {"mode", mode},
            {"proposal_only", true},
            {"queues", queues},
            {"owner_changes", changes},
            {"unassigned", missing},
            {"held", held},
            {"alerts", alerts},
            {"makespan_s", makespan()},
            {"needs_review", !missing.empty() || !alerts.empty()}};
}
