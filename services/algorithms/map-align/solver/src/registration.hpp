#pragma once

#include <opencv2/core.hpp>

#include <filesystem>
#include <optional>
#include <string>
#include <vector>

namespace obv {

struct Pose {
    cv::Point2d origin{};
    double yaw{};
};

enum Cell : unsigned char { unknown, free, occupied };

struct Grid {
    cv::Mat cells; // Row zero is the bottom row, and points use metres.
    double resolution{};
    Pose grid_in_slam;
    bool image_name_mismatch{};
};

struct InteriorQuality {
    double moving_wall_match{};
    double reference_wall_match{};
    double moving_wall_coverage{};
    double reference_wall_coverage{};
    int supported_tiles{};
};

struct Quality {
    double score{};
    double moving_wall_match{};
    double reference_wall_match{};
    double moving_wall_observed{};
    double reference_wall_observed{};
    double observed_overlap{};
    double occupied_free_conflict{};
    int supported_tiles{};
    std::optional<double> runner_up_score;
    std::optional<InteriorQuality> interior;
    std::optional<double> moving_free_space_agreement;
};

struct LandmarkError {
    std::string id;
    std::string kind;
    bool validation{};
    double weight{};
    cv::Point2d reference;
    cv::Point2d aligned;
};

struct LandmarkQuality {
    std::optional<double> fit_rmse;
    std::optional<double> validation_rmse;
    std::optional<double> validation_max;
    std::vector<LandmarkError> errors;
};

struct Match {
    std::optional<Pose> candidate_in_reference;
    Quality quality;
    std::string status;
    std::vector<std::string> reasons;
    double interior_objective_weight{};
    std::optional<LandmarkQuality> landmarks;
    std::optional<cv::Rect> reference_crop; // Column and row from the reference grid's lower-left.
};

Grid load_grid(const std::filesystem::path& pgm, const std::filesystem::path& yaml);
Pose compose(Pose outer, Pose inner);
Pose inverse(Pose pose);
Pose correction(Pose current, Pose final);
std::vector<cv::Point2d> corners(const Grid& grid, Pose pose);
Match align_maps(const Grid& reference, const Grid& moving,
                 std::optional<Pose> initial_in_reference, double wall_tolerance,
                 double interior_weight = 0.85);
struct ReferenceFields {
    std::vector<cv::Point2d> walls;
    cv::Mat distance, free_space;
};

Match align_partial(const Grid& reference, const Grid& moving,
                    std::optional<Pose> initial_in_reference, double wall_tolerance,
                    ReferenceFields* cached = nullptr);
cv::Mat overlay(const Grid& reference, const Grid& moving, std::optional<Pose> candidate,
                const std::string& status, const std::optional<LandmarkQuality>& landmarks = {},
                std::optional<cv::Rect> reference_crop = {});

} // namespace obv
