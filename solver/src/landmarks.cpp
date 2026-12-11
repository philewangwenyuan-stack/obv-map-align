#include "landmarks.hpp"

#include <yaml-cpp/yaml.h>

#include <algorithm>
#include <cmath>
#include <fstream>
#include <iterator>
#include <set>
#include <stdexcept>
#include <string_view>

namespace obv {
namespace {

double scalar(const YAML::Node& node, const char* key, double fallback) {
    if (!node[key]) return fallback;
    const double value = node[key].as<double>();
    if (!std::isfinite(value) || value < 0) throw std::runtime_error(std::string("Invalid config value: ") + key);
    return value;
}

cv::Point2d point(const YAML::Node& node) {
    if (!node.IsSequence() || node.size() != 2) throw std::runtime_error("Expected pixel point [column, row]");
    const cv::Point2d p{node[0].as<double>(), node[1].as<double>()};
    if (!std::isfinite(p.x) || !std::isfinite(p.y)) throw std::runtime_error("Expected finite pixel coordinates");
    return p;
}

cv::Point2d grid_metres(const Grid& grid, cv::Point2d p, const std::string& id) {
    if (p.x < 0 || p.y < 0 || p.x > grid.cells.cols - 1 || p.y > grid.cells.rows - 1)
        throw std::runtime_error("Landmark outside the PGM: " + id);
    return {grid.resolution * (p.x + 0.5), grid.resolution * (grid.cells.rows - p.y - 0.5)};
}

struct Observation {
    const LandmarkPair* pair;
    cv::Point2d reference;
    cv::Point2d moving;
};

bool distributed(const std::vector<Observation>& points, bool reference) {
    cv::Point2d mean{};
    for (const auto& p : points) mean += reference ? p.reference : p.moving;
    mean /= double(points.size());
    double xx{}, xy{}, yy{};
    for (const auto& p : points) {
        const auto d = (reference ? p.reference : p.moving) - mean;
        xx += d.x * d.x;
        xy += d.x * d.y;
        yy += d.y * d.y;
    }
    const double variance = (xx + yy - std::hypot(xx - yy, 2 * xy)) / (2 * points.size());
    return variance >= 0.25 * 0.25;
}

std::optional<Pose> fit_pose(const std::vector<Observation>& points) {
    cv::Point2d fixed{}, moving{};
    double norm = 0;
    const double largest = (*std::max_element(points.begin(), points.end(), [](const auto& a, const auto& b) {
        return a.pair->weight < b.pair->weight;
    })).pair->weight;
    for (const auto& p : points) {
        const double w = p.pair->weight / largest;
        norm += w;
        fixed += p.reference * w;
        moving += p.moving * w;
    }
    fixed /= norm;
    moving /= norm;
    double cosine{}, sine{};
    for (const auto& p : points) {
        const auto a = p.reference - fixed, b = p.moving - moving;
        const double w = p.pair->weight / largest;
        cosine += w * b.dot(a);
        sine += w * b.cross(a);
    }
    if (std::hypot(cosine, sine) < 1e-12) return std::nullopt;
    const Pose rotation{{}, std::atan2(sine, cosine)};
    return Pose{fixed - compose(rotation, {moving, 0}).origin, rotation.yaw};
}

} // namespace

const char* mode_name(AlignmentMode mode) {
    switch (mode) {
        case AlignmentMode::automatic: return "auto";
        case AlignmentMode::equal_walls: return "equal_walls";
        case AlignmentMode::interior_weighted: return "interior_weighted";
        case AlignmentMode::landmarks: return "landmarks";
        case AlignmentMode::partial_overlap: return "partial_overlap";
    }
    throw std::logic_error("Invalid alignment mode");
}

AlignmentConfig load_alignment_config(const std::filesystem::path& path) {
    std::ifstream file(path);
    if (!file) throw std::runtime_error("Cannot open alignment config");
    const auto root = YAML::Load(file);
    if (!root.IsMap()) throw std::runtime_error("Expected a YAML alignment configuration mapping");
    AlignmentConfig config;
    if (root["mode"]) {
        const auto mode = root["mode"].as<std::string>();
        if (mode == "equal_walls") config.mode = AlignmentMode::equal_walls;
        else if (mode == "landmarks") config.mode = AlignmentMode::landmarks;
        else if (mode == "interior_weighted") config.mode = AlignmentMode::interior_weighted;
        else if (mode == "partial_overlap") config.mode = AlignmentMode::partial_overlap;
        else if (mode != "auto") throw std::runtime_error("Unknown alignment mode: " + mode);
    }
    config.wall_tolerance = scalar(root, "wall_tolerance_m", config.wall_tolerance);
    if (const auto weights = root["interior_weighted"]) {
        const auto inside = scalar(weights, "interior_weight", 0.85);
        const auto all = scalar(weights, "all_walls_weight", 0.15);
        const auto max = std::max(inside, all);
        if (max <= 0) throw std::runtime_error("At least one refinement weight must be positive");
        config.interior_weight = (inside / max) / (inside / max + all / max);
    }
    if (config.mode != AlignmentMode::landmarks) return config;
    const auto section = root["landmarks"];
    if (!section || !section.IsMap()) throw std::runtime_error("Missing landmarks configuration");
    if (const auto limits = section["acceptance"]) {
        config.fit_rmse_limit = scalar(limits, "fit_rmse_max_m", config.fit_rmse_limit);
        config.validation_max_limit = scalar(limits, "validation_error_max_m", config.validation_max_limit);
    }
    if (config.fit_rmse_limit <= 0 || config.validation_max_limit <= 0)
        throw std::runtime_error("Landmark error limits must be positive");
    const auto weights = section["weights"];
    const auto pairs = section["pairs"];
    if (!pairs || !pairs.IsSequence()) throw std::runtime_error("Expected landmarks.pairs sequence");
    std::set<std::string> ids;
    for (const auto& item : pairs) {
        LandmarkPair pair;
        pair.id = item["id"].as<std::string>();
        constexpr std::string_view allowed = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789_-";
        if (pair.id.empty() || pair.id.size() > 24 || pair.id.find_first_not_of(allowed) != std::string::npos ||
            !ids.insert(pair.id).second)
            throw std::runtime_error("Expected unique landmark IDs with 1-24 letters, digits, _ or -");
        pair.kind = item["kind"].as<std::string>();
        if (pair.kind != "column_center" && pair.kind != "inner_wall_corner")
            throw std::runtime_error("Only column_center and inner_wall_corner are valid landmark kinds");
        const auto role = item["role"].as<std::string>("fit");
        if (role != "fit" && role != "validation") throw std::runtime_error("Invalid landmark role: " + role);
        pair.validation = role == "validation";
        const auto base = weights ? scalar(weights, pair.kind.c_str(), 1) : 1;
        pair.weight = pair.validation ? 0 : base * scalar(item, "weight", 1);
        if (!pair.validation && (pair.weight <= 0 || !std::isfinite(pair.weight)))
            throw std::runtime_error("Fit landmark weight must be positive and finite");
        pair.reference_px = point(item["reference_px"]);
        pair.moving_px = point(item["moving_px"]);
        config.pairs.push_back(pair);
    }
    return config;
}

Match align_landmarks(const Grid& reference, const Grid& moving, const AlignmentConfig& config) {
    Match result;
    result.landmarks.emplace();
    auto& quality = *result.landmarks;
    std::vector<Observation> fit, validation;
    std::set<std::pair<double, double>> reference_locations, moving_locations;
    for (const auto& p : config.pairs) {
        if (!reference_locations.emplace(p.reference_px.x, p.reference_px.y).second ||
            !moving_locations.emplace(p.moving_px.x, p.moving_px.y).second)
            throw std::runtime_error("Repeated landmark position: " + p.id);
        (p.validation ? validation : fit).push_back(
            {&p, grid_metres(reference, p.reference_px, p.id), grid_metres(moving, p.moving_px, p.id)});
    }
    if (fit.size() < 2) {
        result.status = "needs_review";
        result.reasons.push_back("insufficient_fit_landmarks");
        return result;
    }
    result.candidate_in_reference = fit_pose(fit);
    if (!result.candidate_in_reference) {
        result.status = "needs_review";
        result.reasons.push_back("degenerate_landmark_fit");
        return result;
    }
    const auto evaluate = [&](const std::vector<Observation>& points) {
        double sum = 0, maximum = 0;
        for (const auto& p : points) {
            const auto aligned = compose(*result.candidate_in_reference, {p.moving, 0}).origin;
            const double error = cv::norm(aligned - p.reference);
            sum += error * error;
            maximum = std::max(maximum, error);
            quality.errors.push_back({p.pair->id, p.pair->kind, p.pair->validation,
                                      p.pair->weight, p.reference, aligned});
        }
        return std::pair{std::sqrt(sum / double(points.size())), maximum};
    };
    quality.fit_rmse = evaluate(fit).first;
    if (fit.size() < 3 || !distributed(fit, true) || !distributed(fit, false))
        result.reasons.push_back("insufficient_landmark_geometry");
    if (*quality.fit_rmse > config.fit_rmse_limit) result.reasons.push_back("landmark_fit_rmse_exceeded");
    if (!validation.empty()) {
        const auto [rmse, max] = evaluate(validation);
        quality.validation_rmse = rmse;
        quality.validation_max = max;
        if (max > config.validation_max_limit) result.reasons.push_back("landmark_validation_error_exceeded");
    }
    if (validation.size() < 2) result.reasons.push_back("insufficient_validation_landmarks");
    result.status = result.reasons.empty() ? "accepted" : "needs_review";
    return result;
}

} // namespace obv
