#pragma once

#include "registration.hpp"

namespace obv {

enum class AlignmentMode { automatic, equal_walls, interior_weighted, landmarks, partial_overlap };

struct LandmarkPair {
    std::string id;
    std::string kind;
    bool validation{};
    double weight{};
    cv::Point2d reference_px;
    cv::Point2d moving_px;
};

struct AlignmentConfig {
    AlignmentMode mode = AlignmentMode::automatic;
    double wall_tolerance = 0.10;
    double interior_weight = 0.85;
    double fit_rmse_limit = 0.10;
    double validation_max_limit = 0.10;
    std::vector<LandmarkPair> pairs;
};

const char* mode_name(AlignmentMode mode);
AlignmentConfig load_alignment_config(const std::filesystem::path& path);
Match align_landmarks(const Grid& reference, const Grid& moving, const AlignmentConfig& config);

} // namespace obv
