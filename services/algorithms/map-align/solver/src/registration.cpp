#include "registration.hpp"

#include <opencv2/imgcodecs.hpp>
#include <opencv2/imgproc.hpp>
#include <opencv2/core/hal/intrin.hpp>
#include <opencv2/core/utility.hpp>
#include <yaml-cpp/yaml.h>

#include <algorithm>
#include <array>
#include <cmath>
#include <fstream>
#include <iterator>
#include <limits>
#include <set>
#include <stdexcept>

namespace obv {
namespace {

constexpr double pi = 3.14159265358979323846;
constexpr double degree = pi / 180;
constexpr double partial_wall_weight = 0.65;

struct Rotation {
    double c;
    double s;
    explicit Rotation(double yaw) : c(std::cos(yaw)), s(std::sin(yaw)) {}
    cv::Point2d operator()(cv::Point2d p) const {
        return {c * p.x - s * p.y, s * p.x + c * p.y};
    }
};

std::vector<cv::Point2d> mask_points(const cv::Mat& mask, double resolution) {
    std::vector<cv::Point> indexes;
    cv::findNonZero(mask, indexes);
    std::vector<cv::Point2d> points;
    // Coarser sampling of very dense masks bounds the work per candidate.
    auto stride = std::max<std::size_t>(1, (indexes.size() + 39999) / 40000);
    for (std::size_t i = 0; i < indexes.size(); i += stride) {
        const auto p = indexes[i];
        points.emplace_back((p.x + 0.5) * resolution, (p.y + 0.5) * resolution);
    }
    return points;
}

cv::Mat distance_field(const cv::Mat& feature_mask, double resolution) {
    cv::Mat distance;
    cv::distanceTransform(feature_mask == 0, distance, cv::DIST_L2, cv::DIST_MASK_PRECISE);
    distance *= resolution;
    return distance;
}

cv::Mat interior_wall_mask(const Grid& grid, const cv::Mat& wall_mask) {
    // Remove thin scan rays and bridge small breaks before extracting the building
    // footprint. Filling its external contours retains enclosed unknown columns.
    const auto kernel = [&](double radius) {
        const int cells = cvRound(std::min(radius / grid.resolution,
                                          double(std::min(grid.cells.cols, grid.cells.rows) / 2)));
        return cv::getStructuringElement(cv::MORPH_ELLIPSE, {2 * cells + 1, 2 * cells + 1});
    };
    cv::Mat observed = grid.cells != unknown;
    cv::morphologyEx(observed, observed, cv::MORPH_OPEN, kernel(0.25));
    cv::morphologyEx(observed, observed, cv::MORPH_CLOSE, kernel(0.40));
    std::vector<std::vector<cv::Point>> contours;
    cv::findContours(observed, contours, cv::RETR_EXTERNAL, cv::CHAIN_APPROX_SIMPLE);
    double largest = 0;
    for (const auto& contour : contours) largest = std::max(largest, cv::contourArea(contour));
    cv::Mat footprint = cv::Mat::zeros(observed.size(), CV_8U);
    const double minimum_area = std::max(4 / (grid.resolution * grid.resolution), 0.05 * largest);
    for (std::size_t i = 0; i < contours.size(); ++i) {
        if (cv::contourArea(contours[i]) >= minimum_area)
            cv::drawContours(footprint, contours, static_cast<int>(i), cv::Scalar(255), cv::FILLED);
    }
    // Treat the raster edge as exterior even when the footprint touches it.
    cv::Mat padded, distance;
    cv::copyMakeBorder(footprint, padded, 1, 1, 1, 1, cv::BORDER_CONSTANT, cv::Scalar(0));
    cv::distanceTransform(padded, distance, cv::DIST_L2, cv::DIST_MASK_PRECISE);
    return (distance(cv::Rect(1, 1, observed.cols, observed.rows)) * grid.resolution >= 0.55) & wall_mask;
}

cv::Point2d centroid(const std::vector<cv::Point2d>& points) {
    cv::Point2d result{};
    for (auto point : points) result += point;
    return result / static_cast<double>(points.size());
}

double distance_at(const cv::Mat& field, cv::Point2d p) {
    // Bilinear interpolation at the physical pixel centres.
    if (p.x < -0.5 || p.y < -0.5 ||
        p.x >= field.cols - 0.5 || p.y >= field.rows - 0.5) {
        return std::numeric_limits<double>::infinity();
    }
    p.x = std::clamp(p.x, 0.0, static_cast<double>(field.cols - 1));
    p.y = std::clamp(p.y, 0.0, static_cast<double>(field.rows - 1));
    int x = static_cast<int>(p.x), y = static_cast<int>(p.y);
    int right = std::min(x + 1, field.cols - 1), above = std::min(y + 1, field.rows - 1);
    return std::lerp(std::lerp(field.at<float>(y, x), field.at<float>(y, right), float(p.x - x)),
                     std::lerp(field.at<float>(above, x), field.at<float>(above, right), float(p.x - x)),
                     float(p.y - y));
}

double wall_score(const std::vector<cv::Point2d>& points, const cv::Mat& field,
                  double resolution, Pose transform, double tolerance) {
    const Rotation rotate(transform.yaw);
    const std::size_t stride = std::max<std::size_t>(1, (points.size() + 3999) / 4000);
    double sum = 0;
    std::size_t count = 0;
    for (std::size_t i = 0; i < points.size(); i += stride, ++count) {
        const auto p = (rotate(points[i]) + transform.origin) / resolution - cv::Point2d{0.5, 0.5};
        const double d = distance_at(field, p) / tolerance;
        if (d < 3) sum += std::exp(-d * d);
    }
    return sum / static_cast<double>(count);
}

struct Candidate {
    Pose pose;
    double score;
};

bool distinct(Pose first, Pose second, cv::Point2d pivot) {
    const auto a = Rotation(first.yaw)(pivot) + first.origin;
    const auto b = Rotation(second.yaw)(pivot) + second.origin;
    return cv::norm(a - b) > 0.75 || std::abs(std::remainder(first.yaw - second.yaw, 2 * pi)) > 4 * degree;
}

// Tiled valid cross-correlation. Each reference tile includes the template halo
// to its right and below so the retained output contains no circular wraparound.
class PartialCorrelation {
public:
    struct Workspace {
        cv::Mat wall_spectrum, free_spectrum, combined;
    };

    PartialCorrelation(const cv::Mat& wall, const cv::Mat& free, int pattern_side)
        : output_size_(wall.cols - pattern_side + 1, wall.rows - pattern_side + 1),
          fft_size_(fft_side(output_size_.width, pattern_side),
                    fft_side(output_size_.height, pattern_side)) {
        const cv::Size stride = fft_size_ - cv::Size(pattern_side - 1, pattern_side - 1);
        for (int y = 0; y < output_size_.height; y += stride.height) {
            for (int x = 0; x < output_size_.width; x += stride.width) {
                const cv::Rect input(x, y, std::min(fft_size_.width, wall.cols - x),
                                     std::min(fft_size_.height, wall.rows - y));
                const cv::Rect output(x, y, input.width - pattern_side + 1,
                                      input.height - pattern_side + 1);
                tiles_.push_back({output, spectrum(wall(input)), spectrum(free(input))});
            }
        }
    }

    void correlate(const cv::Mat& wall_pattern, const cv::Mat& free_pattern,
                   double wall_weight, double free_weight, Workspace& work, cv::Mat& scores) const {
        transform(wall_pattern, work.wall_spectrum);
        transform(free_pattern, work.free_spectrum);
        scores.create(output_size_, CV_32F);
        for (const auto& tile : tiles_) {
            combine(tile, work, static_cast<float>(wall_weight), static_cast<float>(free_weight));
            cv::dft(work.combined, work.combined, cv::DFT_INVERSE | cv::DFT_SCALE, tile.output.height);
            work.combined(cv::Rect(0, 0, tile.output.width, tile.output.height)).copyTo(scores(tile.output));
        }
    }

private:
    struct Tile {
        cv::Rect output;
        cv::Mat wall, free;
    };

    // Real DFTs pack horizontal complex pairs starting at column 1. The DC
    // and (for even widths) Nyquist columns are packed vertically instead.
    static void combine(const Tile& tile, Workspace& work, float wall_weight, float free_weight) {
        const int rows = tile.wall.rows, cols = tile.wall.cols;
        work.combined.create(tile.wall.size(), CV_32F);
        const auto scalar_pair = [&](int y, int x, int dy, int dx) {
            const auto read = [&](const cv::Mat& matrix) {
                return cv::Complexf(matrix.at<float>(y, x), matrix.at<float>(y + dy, x + dx));
            };
            const auto value = read(tile.wall) * read(work.wall_spectrum).conj() * wall_weight +
                               read(tile.free) * read(work.free_spectrum).conj() * free_weight;
            work.combined.at<float>(y, x) = value.re;
            work.combined.at<float>(y + dy, x + dx) = value.im;
        };
        const auto vertical = [&](int x) {
            const auto real_bin = [&](int y) {
                work.combined.at<float>(y, x) =
                    tile.wall.at<float>(y, x) * work.wall_spectrum.at<float>(y, x) * wall_weight +
                    tile.free.at<float>(y, x) * work.free_spectrum.at<float>(y, x) * free_weight;
            };
            real_bin(0);
            for (int y = 1; y + 1 < rows; y += 2) scalar_pair(y, x, 1, 0);
            if (rows % 2 == 0) real_bin(rows - 1);
        };
        vertical(0);
        if (cols % 2 == 0) vertical(cols - 1);

        const auto ww = cv::v_setall_f32(wall_weight);
        const auto fw = cv::v_setall_f32(free_weight);
        for (int y = 0; y < rows; ++y) {
            int x = 1;
            for (; x + 7 < cols; x += 8) {
                cv::v_float32x4 ar, ai, br, bi, cr, ci, dr, di;
                cv::v_load_deinterleave(tile.wall.ptr<float>(y) + x, ar, ai);
                cv::v_load_deinterleave(work.wall_spectrum.ptr<float>(y) + x, br, bi);
                cv::v_load_deinterleave(tile.free.ptr<float>(y) + x, cr, ci);
                cv::v_load_deinterleave(work.free_spectrum.ptr<float>(y) + x, dr, di);
                const auto real = (ar * br + ai * bi) * ww + (cr * dr + ci * di) * fw;
                const auto imag = (ai * br - ar * bi) * ww + (ci * dr - cr * di) * fw;
                cv::v_store_interleave(work.combined.ptr<float>(y) + x, real, imag);
            }
            for (; x + 1 < cols; x += 2) scalar_pair(y, x, 0, 1);
        }
    }

    static int fft_side(int output_side, int pattern_side) {
        const int halo = pattern_side - 1;
        // Aim for three pattern widths of valid output per tile to limit cache pressure.
        const int target = std::clamp(3 * pattern_side + halo, 256, 1024);
        const int stride = cv::getOptimalDFTSize(target) - halo;
        // Shrink the transform to fit the same tile count with less padding.
        const int tiles = (output_side + stride - 1) / stride;
        return cv::getOptimalDFTSize((output_side + tiles - 1) / tiles + halo);
    }

    cv::Mat spectrum(const cv::Mat& source) const {
        cv::Mat result;
        transform(source, result);
        return result;
    }

    void transform(const cv::Mat& source, cv::Mat& buffer) const {
        buffer.create(fft_size_, CV_32F);
        // The real DFT uses packed spectra. Rows below the source are implicit zeros.
        buffer.rowRange(0, source.rows).setTo(0);
        source.copyTo(buffer(cv::Rect(0, 0, source.cols, source.rows)));
        cv::dft(buffer, buffer, 0, source.rows);
    }

    cv::Size output_size_, fft_size_;
    std::vector<Tile> tiles_;
};

std::vector<Candidate> coarse_search(const Grid& reference, const std::vector<cv::Point2d>& fixed,
                                     const std::vector<cv::Point2d>& moving, double tolerance,
                                     const std::vector<cv::Point2d>& moving_free = {}) {
    const bool partial = !moving_free.empty();
    const auto centre = centroid(moving);
    double radius = 0;
    for (auto p : moving) radius = std::max(radius, cv::norm(p - centre));
    for (auto p : moving_free) radius = std::max(radius, cv::norm(p - centre));
    const double max_side = partial ? 900 : 450;
    const double step = std::max({partial ? 0.30 : 0.15, 2 * reference.resolution, radius / 230,
                                 reference.cells.cols * reference.resolution / max_side,
                                 reference.cells.rows * reference.resolution / max_side});
    const int pad = static_cast<int>(std::ceil(radius / step)) + 2;
    const int width = static_cast<int>(std::ceil(reference.cells.cols * reference.resolution / step));
    const int height = static_cast<int>(std::ceil(reference.cells.rows * reference.resolution / step));
    const int field_border = 2 * pad;
    cv::Mat wall(height + 2 * field_border, width + 2 * field_border, CV_8U, cv::Scalar(255));
    for (auto p : fixed) {
        wall.at<unsigned char>(cvRound(p.y / step) + field_border,
                               cvRound(p.x / step) + field_border) = 0;
    }
    cv::Mat field;
    cv::distanceTransform(wall, field, cv::DIST_L2, cv::DIST_MASK_PRECISE);
    field *= step / std::max(1.6 * step, tolerance);
    cv::multiply(field, field, field, -1);
    cv::exp(field, field);
    const int pattern_side = 2 * pad + 1;
    std::optional<PartialCorrelation> partial_correlation;
    if (partial) {
        const cv::Mat mask = reference.cells == free;
        cv::Mat free_mask, low_resolution, free_field;
        mask.convertTo(free_mask, CV_32F, 1.0 / 255);
        cv::resize(free_mask, low_resolution, {width, height}, 0, 0, cv::INTER_AREA);
        cv::copyMakeBorder(low_resolution, free_field, field_border, field_border,
                           field_border, field_border, cv::BORDER_CONSTANT, cv::Scalar(0));
        partial_correlation.emplace(field, free_field, pattern_side);
        field.release();
    }

    constexpr int angle_count = 180, peaks_per_angle = 3;
    std::array<std::array<Candidate, peaks_per_angle>, angle_count> peaks{};
    const int r = std::max(2, cvRound((partial ? 2.5 : 0.75) / step));
    cv::parallel_for_(cv::Range(0, angle_count), [&](const cv::Range& range) {
        cv::Mat pattern(pattern_side, pattern_side, CV_32F), free_pattern, correlation;
        if (partial) free_pattern.create(pattern.size(), pattern.type());
        PartialCorrelation::Workspace workspace;
        for (int angle_index = range.start; angle_index < range.end; ++angle_index) {
            const double yaw = (2 * angle_index - 180) * degree;
            const Rotation rotate(yaw);
            const auto rasterize = [&](const auto& points, cv::Mat& raster) {
                raster.setTo(0);
                for (auto p : points) {
                    const auto q = rotate(p - centre) / step;
                    raster.at<float>(cvRound(q.y) + pad, cvRound(q.x) + pad) += 1;
                }
            };
            rasterize(moving, pattern);
            if (partial) {
                rasterize(moving_free, free_pattern);
                partial_correlation->correlate(pattern, free_pattern, partial_wall_weight / moving.size(),
                                               (1 - partial_wall_weight) / moving_free.size(), workspace, correlation);
            } else {
                cv::matchTemplate(field, pattern, correlation, cv::TM_CCORR);
            }
            // Each angle writes its own peaks. Padding allows centroids outside the reference.
            for (auto& peak : peaks[angle_index]) {
                double score;
                cv::Point location;
                cv::minMaxLoc(correlation, nullptr, &score, nullptr, &location);
                const auto position = cv::Point2d(location - cv::Point{pad, pad}) * step;
                peak = {{position - rotate(centre), yaw}, partial ? score : score / moving.size()};
                cv::rectangle(correlation, cv::Rect(location.x - r, location.y - r, 2 * r + 1, 2 * r + 1),
                              cv::Scalar(-1), cv::FILLED);
            }
        }
    }, std::min(angle_count, 2 * std::max(1, cv::getNumThreads())));
    std::vector<Candidate> candidates;
    candidates.reserve(angle_count * peaks_per_angle);
    for (const auto& angle_peaks : peaks) {
        candidates.insert(candidates.end(), angle_peaks.begin(), angle_peaks.end());
    }
    std::sort(candidates.begin(), candidates.end(), [](auto a, auto b) { return a.score > b.score; });
    std::vector<Candidate> shortlist;
    for (const auto& c : candidates) {
        if (std::all_of(shortlist.begin(), shortlist.end(),
                        [&](const auto& kept) { return distinct(c.pose, kept.pose, centre); })) {
            shortlist.push_back(c);
        }
        if (shortlist.size() == 16) break;
    }
    return shortlist;
}

struct WallCheck {
    double observed{};
    double matched{};
    std::size_t count{};
    std::size_t conflicts{};
};

Cell cell_at(const Grid& grid, cv::Point2d position) {
    const auto p = position / grid.resolution;
    if (p.x < 0 || p.y < 0 || p.x >= grid.cells.cols || p.y >= grid.cells.rows) return unknown;
    return static_cast<Cell>(grid.cells.at<unsigned char>(int(p.y), int(p.x)));
}

WallCheck check_walls(const std::vector<cv::Point2d>& walls, const Grid& other, const cv::Mat& distance,
                      Pose transform, double tolerance, std::set<std::pair<int, int>>* tiles = nullptr) {
    WallCheck result;
    const Rotation rotate(transform.yaw);
    for (auto p : walls) {
        const auto q = rotate(p) + transform.origin;
        const Cell state = cell_at(other, q);
        const double d = distance_at(distance, q / other.resolution - cv::Point2d{0.5, 0.5});
        const bool matched = d <= tolerance;
        if (state != unknown || matched) {
            ++result.count;
            if (matched) {
                ++result.matched;
                if (tiles) tiles->emplace(int(std::floor(q.x / 2)), int(std::floor(q.y / 2)));
            } else if (state == free) {
                ++result.conflicts;
            }
        }
    }
    result.observed = double(result.count) / walls.size();
    result.matched /= std::max<std::size_t>(1, result.count);
    return result;
}

double known_overlap(const std::vector<cv::Point2d>& points, const Grid& other, Pose transform) {
    const Rotation rotate(transform.yaw);
    std::size_t count = 0;
    for (auto p : points) count += cell_at(other, rotate(p) + transform.origin) != unknown;
    return double(count) / std::max<std::size_t>(1, points.size());
}

template <typename Score>
void refine_candidates(std::vector<Candidate>& candidates, cv::Point2d centre,
                       double tolerance, Score score) {
    const auto refine = [&](Candidate& c) {
        for (const double scale : {std::max(0.32, 2 * tolerance), std::max(0.18, 1.4 * tolerance), tolerance}) {
            c.score = score(c.pose, scale);
            const double xy = scale * 0.45;
            const double yaw = (scale / std::max(2.0, cv::norm(centre))) * 0.8;
            for (int level = 0; level < 3; ++level) {
                const double shrink = std::ldexp(1.0, -level);
                for (int iteration = 0; iteration < 12; ++iteration) {
                    Candidate best = c;
                    for (const auto direction : {-1, 1}) {
                        for (int axis = 0; axis < 3; ++axis) {
                            Pose p = c.pose;
                            if (axis == 0) p.origin.x += direction * xy * shrink;
                            if (axis == 1) p.origin.y += direction * xy * shrink;
                            if (axis == 2) {
                                p.yaw = std::remainder(p.yaw + direction * yaw * shrink, 2 * pi);
                                p.origin += Rotation(c.pose.yaw)(centre) - Rotation(p.yaw)(centre);
                            }
                            const double value = score(p, scale);
                            if (value > best.score + 1e-8) best = {p, value};
                        }
                    }
                    if (best.score <= c.score) break;
                    c = best;
                }
            }
        }
    };
    cv::parallel_for_(cv::Range(0, static_cast<int>(candidates.size())), [&](const cv::Range& range) {
        for (int i = range.start; i < range.end; ++i) refine(candidates[i]);
    });
    std::sort(candidates.begin(), candidates.end(), [](auto a, auto b) { return a.score > b.score; });
}

void select_candidate(Match& result, const std::vector<Candidate>& candidates, cv::Point2d centre) {
    const auto& best = candidates.front();
    result.candidate_in_reference = best.pose;
    result.quality.score = best.score;
    for (const auto& c : candidates) {
        if (distinct(best.pose, c.pose, centre)) {
            result.quality.runner_up_score = c.score;
            break;
        }
    }
}

void evaluate_walls(Match& result, const Grid& reference, const Grid& moving,
                    const std::vector<cv::Point2d>& fixed_walls, const std::vector<cv::Point2d>& moving_walls,
                    const cv::Mat& fixed_distance, const cv::Mat& moving_distance, Pose pose, double tolerance) {
    auto& q = result.quality;
    std::set<std::pair<int, int>> tiles;
    const auto forward = check_walls(moving_walls, reference, fixed_distance, pose, tolerance, &tiles);
    const auto backward = check_walls(fixed_walls, moving, moving_distance, inverse(pose), tolerance);
    q.moving_wall_match = forward.matched;
    q.reference_wall_match = backward.matched;
    q.moving_wall_observed = forward.observed;
    q.reference_wall_observed = backward.observed;
    q.occupied_free_conflict = double(forward.conflicts + backward.conflicts) /
                               std::max<std::size_t>(1, forward.count + backward.count);
    q.observed_overlap = std::min(
        known_overlap(mask_points(moving.cells != unknown, moving.resolution), reference, pose),
        known_overlap(mask_points(reference.cells != unknown, reference.resolution), moving, inverse(pose)));
    q.supported_tiles = static_cast<int>(tiles.size());
    if (q.observed_overlap < 0.25) result.reasons.push_back("low_observed_overlap");
    if (std::min(q.moving_wall_observed, q.reference_wall_observed) < 0.35)
        result.reasons.push_back("insufficient_wall_coverage");
    if (std::min(q.moving_wall_match, q.reference_wall_match) < 0.65)
        result.reasons.push_back("low_bidirectional_wall_match");
    if (q.occupied_free_conflict > 0.20) result.reasons.push_back("occupied_free_conflict");
    if (q.supported_tiles < 4) result.reasons.push_back("limited_spatial_support");
    if (q.runner_up_score && q.score - *q.runner_up_score < 0.04)
        result.reasons.push_back("ambiguous_runner_up");
}

cv::Rect overlap_crop(const Grid& reference, const Grid& moving, Pose moving_pose) {
    const auto footprint = corners(moving, moving_pose);
    auto lower = footprint.front(), upper = lower;
    for (auto p : footprint) {
        lower.x = std::min(lower.x, p.x);
        lower.y = std::min(lower.y, p.y);
        upper.x = std::max(upper.x, p.x);
        upper.y = std::max(upper.y, p.y);
    }
    const auto limit = [](double coordinate, int size) {
        return static_cast<int>(std::clamp(coordinate, 0.0, static_cast<double>(size)));
    };
    constexpr double margin = 1.0;
    const auto r = reference.resolution;
    const int x0 = limit(std::floor((lower.x - margin) / r), reference.cells.cols);
    const int x1 = limit(std::ceil((upper.x + margin) / r), reference.cells.cols);
    const int y0 = limit(std::floor((lower.y - margin) / r), reference.cells.rows);
    const int y1 = limit(std::ceil((upper.y + margin) / r), reference.cells.rows);
    return {x0, y0, x1 - x0, y1 - y0};
}

} // namespace

Pose compose(Pose outer, Pose inner) {
    return {Rotation(outer.yaw)(inner.origin) + outer.origin, std::remainder(outer.yaw + inner.yaw, 2 * pi)};
}

Pose inverse(Pose pose) {
    return {Rotation(-pose.yaw)(-pose.origin), -pose.yaw};
}

Pose correction(Pose current, Pose final) {
    return {final.origin - current.origin, std::remainder(final.yaw - current.yaw, 2 * pi)};
}

std::vector<cv::Point2d> corners(const Grid& grid, Pose pose) {
    const double w = grid.cells.cols * grid.resolution, h = grid.cells.rows * grid.resolution;
    std::vector<cv::Point2d> points{{0, 0}, {w, 0}, {w, h}, {0, h}};
    const Rotation rotate(pose.yaw);
    for (auto& point : points) point = rotate(point) + pose.origin;
    return points;
}

Grid load_grid(const std::filesystem::path& pgm, const std::filesystem::path& yaml) {
    std::ifstream metadata(yaml);
    if (!metadata) throw std::runtime_error("Cannot open map YAML");
    const auto config = YAML::Load(metadata);
    if (config["mode"] && config["mode"].as<std::string>() != "trinary")
        throw std::runtime_error("Only trinary ROS occupancy map mode is supported");
    const auto origin = config["origin"];
    if (!origin.IsSequence() || origin.size() != 3) throw std::runtime_error("Expected origin [x, y, yaw]");
    Grid grid;
    grid.resolution = config["resolution"].as<double>();
    grid.grid_in_slam = {{origin[0].as<double>(), origin[1].as<double>()}, origin[2].as<double>()};
    const double lo = config["free_thresh"].as<double>(), hi = config["occupied_thresh"].as<double>();
    const int negate = config["negate"].as<int>();
    if (!(std::isfinite(grid.resolution) && grid.resolution > 0 && 0 <= lo && lo < hi && hi <= 1 &&
          std::isfinite(grid.grid_in_slam.origin.x) && std::isfinite(grid.grid_in_slam.origin.y) &&
          std::isfinite(grid.grid_in_slam.yaw) && (negate == 0 || negate == 1))) {
        throw std::runtime_error("Invalid map resolution, pose, thresholds or negate");
    }
    grid.image_name_mismatch = config["image"] &&
        std::filesystem::u8path(config["image"].as<std::string>()).filename() != pgm.filename();
    std::ifstream input(pgm, std::ios::binary);
    if (!input) throw std::runtime_error("Cannot open PGM");
    const std::vector<unsigned char> bytes{std::istreambuf_iterator<char>(input), {}};
    if (bytes.size() < 3 || bytes[0] != 'P' || (bytes[1] != '5' && bytes[1] != '2'))
        throw std::runtime_error("Expected a P5 or P2 PGM image");
    cv::Mat raw = cv::imdecode(bytes, cv::IMREAD_UNCHANGED);
    if (raw.empty() || raw.type() != CV_8UC1) throw std::runtime_error("Expected a readable 8-bit PGM");
    grid.cells.create(raw.size(), CV_8U);
    for (int row = 0; row < raw.rows; ++row) {
        for (int col = 0; col < raw.cols; ++col) {
            const double gray = raw.at<unsigned char>(raw.rows - 1 - row, col) / 255.0;
            const double probability = negate ? gray : 1 - gray;
            grid.cells.at<unsigned char>(row, col) = probability > hi ? occupied : probability < lo ? free : unknown;
        }
    }
    return grid;
}

Match align_maps(const Grid& reference, const Grid& moving, std::optional<Pose> initial, double tolerance,
                 double interior_weight) {
    const cv::Mat fixed_mask = reference.cells == occupied, moving_mask = moving.cells == occupied;
    const auto fixed_walls = mask_points(fixed_mask, reference.resolution);
    const auto moving_walls = mask_points(moving_mask, moving.resolution);
    Match result;
    if (fixed_walls.size() < 20 || moving_walls.size() < 20) {
        result.status = "no_match";
        result.reasons.push_back("insufficient_wall_pixels");
        return result;
    }
    const auto fixed_distance = distance_field(fixed_mask, reference.resolution);
    const auto moving_distance = distance_field(moving_mask, moving.resolution);
    const auto fixed_interior_mask = interior_wall_mask(reference, fixed_mask);
    const auto moving_interior_mask = interior_wall_mask(moving, moving_mask);
    const auto fixed_interior = mask_points(fixed_interior_mask, reference.resolution);
    const auto moving_interior = mask_points(moving_interior_mask, moving.resolution);
    cv::Mat fixed_interior_distance, moving_interior_distance;
    const auto has_interior_support = [](const auto& points) {
        std::set<std::pair<int, int>> tiles;
        for (auto point : points) tiles.emplace(int(point.x / 2), int(point.y / 2));
        return points.size() >= 30 && tiles.size() >= 4;
    };
    if (has_interior_support(fixed_interior) && has_interior_support(moving_interior)) {
        fixed_interior_distance = distance_field(fixed_interior_mask, reference.resolution);
        moving_interior_distance = distance_field(moving_interior_mask, moving.resolution);
        result.interior_objective_weight = interior_weight;
    }
    const auto centre = centroid(moving_walls);
    auto candidates = coarse_search(reference, fixed_walls, moving_walls, tolerance);
    if (initial) candidates.push_back({*initial, 0});
    const auto score = [&](Pose pose, double scale) {
        const auto backward = inverse(pose);
        const double global = 0.5 * (wall_score(moving_walls, fixed_distance, reference.resolution, pose, scale) +
                                     wall_score(fixed_walls, moving_distance, moving.resolution, backward, scale));
        if (result.interior_objective_weight == 0) return global;
        const double interior = 0.5 * (
            wall_score(moving_interior, fixed_interior_distance, reference.resolution, pose, scale) +
            wall_score(fixed_interior, moving_interior_distance, moving.resolution, backward, scale));
        return std::lerp(global, interior, result.interior_objective_weight);
    };
    refine_candidates(candidates, centre, tolerance, score);
    select_candidate(result, candidates, centre);
    const auto best = candidates.front();
    auto& q = result.quality;
    evaluate_walls(result, reference, moving, fixed_walls, moving_walls,
                   fixed_distance, moving_distance, best.pose, tolerance);
    if (!fixed_interior_distance.empty()) {
        std::set<std::pair<int, int>> interior_tiles;
        const auto a = check_walls(moving_interior, reference, fixed_interior_distance,
                                   best.pose, tolerance, &interior_tiles);
        const auto b = check_walls(fixed_interior, moving, moving_interior_distance, inverse(best.pose), tolerance);
        q.interior = InteriorQuality{a.matched, b.matched, a.observed, b.observed,
                                     static_cast<int>(interior_tiles.size())};
        if (result.interior_objective_weight > 0 &&
            (std::min(a.matched, b.matched) < 0.65 || std::min(a.observed, b.observed) < 0.35 ||
             interior_tiles.size() < 4)) {
            result.reasons.push_back("insufficient_interior_agreement");
        }
    }
    result.status = result.reasons.empty() ? "accepted" : "needs_review";
    return result;
}

Match align_partial(const Grid& reference, const Grid& moving, std::optional<Pose> initial,
                    double tolerance, ReferenceFields* cached) {
    ReferenceFields temporary;
    auto& fields = cached ? *cached : temporary;
    const cv::Mat moving_mask = moving.cells == occupied;
    if (fields.walls.empty())
        fields.walls = mask_points(reference.cells == occupied, reference.resolution);
    const auto& fixed_walls = fields.walls;
    const auto moving_walls = mask_points(moving_mask, moving.resolution);
    const auto moving_free = mask_points(moving.cells == free, moving.resolution);
    Match result;
    if (fixed_walls.size() < 20 || moving_walls.size() < 20) {
        result.status = "no_match";
        result.reasons.push_back("insufficient_wall_pixels");
        return result;
    }
    if (moving_free.size() < 20 || (fields.free_space.empty() && cv::countNonZero(reference.cells == free) < 20)) {
        result.status = "no_match";
        result.reasons.push_back("insufficient_free_space");
        return result;
    }

    const auto centre = centroid(moving_walls);
    auto candidates = coarse_search(reference, fixed_walls, moving_walls, tolerance, moving_free);
    if (initial) candidates.push_back({*initial, 0});
    if (fields.distance.empty())
        fields.distance = distance_field(reference.cells == occupied, reference.resolution);
    if (fields.free_space.empty()) {
        const cv::Mat free_mask = reference.cells == free;
        cv::Mat normalized;
        free_mask.convertTo(normalized, CV_32F, 1.0 / 255);
        fields.free_space = std::move(normalized);
    }
    const auto& fixed_distance = fields.distance;
    const auto& free_field = fields.free_space;
    const auto free_score = [&](Pose pose) {
        const Rotation rotate(pose.yaw);
        const auto stride = std::max<std::size_t>(1, (moving_free.size() + 3999) / 4000);
        double sum = 0;
        std::size_t count = 0;
        for (std::size_t i = 0; i < moving_free.size(); i += stride, ++count) {
            const auto point = (rotate(moving_free[i]) + pose.origin) / reference.resolution -
                               cv::Point2d{0.5, 0.5};
            const auto value = distance_at(free_field, point);
            if (std::isfinite(value)) sum += value;
        }
        return sum / static_cast<double>(count);
    };
    const auto score = [&](Pose pose, double scale) {
        const double walls = wall_score(moving_walls, fixed_distance, reference.resolution, pose, 2 * scale);
        return std::lerp(free_score(pose), walls, partial_wall_weight);
    };
    refine_candidates(candidates, centre, tolerance, score);
    select_candidate(result, candidates, centre);
    const auto pose = *result.candidate_in_reference;
    result.quality.moving_free_space_agreement = free_score(pose);
    const auto crop = overlap_crop(reference, moving, pose);
    if (crop.empty()) {
        result.status = "needs_review";
        result.reasons.push_back("low_observed_overlap");
        return result;
    }
    result.reference_crop = crop;
    Grid local = reference;
    local.cells = reference.cells(crop);
    const auto local_walls = mask_points(local.cells == occupied, local.resolution);
    if (local_walls.size() < 20) {
        result.status = "needs_review";
        result.reasons.push_back("insufficient_wall_pixels");
        return result;
    }
    const Pose local_pose{pose.origin - cv::Point2d(crop.tl()) * local.resolution, pose.yaw};
    evaluate_walls(result, local, moving, local_walls, moving_walls, fixed_distance(crop),
                   distance_field(moving_mask, moving.resolution), local_pose, tolerance);
    if (*result.quality.moving_free_space_agreement < 0.55)
        result.reasons.push_back("low_moving_free_space_agreement");
    const auto& quality = result.quality;
    if (quality.moving_wall_match * quality.moving_wall_observed < 0.55)
        result.reasons.push_back("low_moving_wall_support");
    result.status = result.reasons.empty() ? "accepted" : "needs_review";
    return result;
}

cv::Mat overlay(const Grid& reference, const Grid& moving, std::optional<Pose> candidate,
                const std::string& status, const std::optional<LandmarkQuality>& landmarks,
                std::optional<cv::Rect> reference_crop) {
    if (reference_crop) {
        Grid local = reference;
        local.cells = reference.cells(*reference_crop);
        if (candidate) candidate->origin -= cv::Point2d(reference_crop->tl()) * reference.resolution;
        return overlay(local, moving, candidate, status, landmarks);
    }
    auto bounds = corners(reference, {});
    if (candidate) {
        const auto moving_corners = corners(moving, *candidate);
        bounds.insert(bounds.end(), moving_corners.begin(), moving_corners.end());
    }
    cv::Point2d lower = bounds.front(), upper = lower;
    for (auto p : bounds) {
        lower.x = std::min(lower.x, p.x); lower.y = std::min(lower.y, p.y);
        upper.x = std::max(upper.x, p.x); upper.y = std::max(upper.y, p.y);
    }
    const double pixel = std::max({std::min(reference.resolution, moving.resolution),
                                  (upper.x - lower.x) / 1350, (upper.y - lower.y) / 1350});
    lower -= cv::Point2d{8, 8} * pixel;
    upper += cv::Point2d{8, 8} * pixel;
    const cv::Size size(int(std::ceil((upper.x - lower.x) / pixel)), int(std::ceil((upper.y - lower.y) / pixel)));
    const auto raster = [&](const Grid& grid, Pose pose) {
        const Rotation turn(pose.yaw);
        const auto p = (turn(cv::Point2d{0.5, 0.5} * grid.resolution) + pose.origin - lower) / pixel -
                       cv::Point2d{0.5, 0.5};
        const double scale = grid.resolution / pixel;
        const cv::Matx23d transform(turn.c * scale, -turn.s * scale, p.x,
                                     turn.s * scale, turn.c * scale, p.y);
        cv::Mat layer;
        cv::warpAffine(grid.cells, layer, transform, size, cv::INTER_NEAREST, cv::BORDER_CONSTANT, cv::Scalar(unknown));
        return layer;
    };
    const cv::Mat fixed = raster(reference, {});
    const cv::Mat mobile = candidate ? raster(moving, *candidate) : cv::Mat::zeros(size, CV_8U);
    cv::Mat image(size, CV_8UC3, cv::Scalar(212, 215, 220));
    image.setTo(cv::Scalar(247, 248, 248), (fixed == free) | (mobile == free));
    image.setTo(cv::Scalar(173, 92, 23), fixed == occupied);
    image.setTo(cv::Scalar(34, 83, 219), mobile == occupied);
    image.setTo(cv::Scalar(115, 153, 21), (fixed == occupied) & (mobile == occupied));
    cv::flip(image, image, 0);
    if (landmarks) {
        const auto to_pixel = [&](cv::Point2d p) {
            const auto q = (p - lower) / pixel - cv::Point2d{0.5, 0.5};
            return cv::Point{cvRound(q.x), image.rows - 1 - cvRound(q.y)};
        };
        for (const auto& item : landmarks->errors) {
            const auto ref = to_pixel(item.reference), actual = to_pixel(item.aligned);
            const cv::Scalar color = item.validation ? cv::Scalar(20, 115, 192) : cv::Scalar(116, 40, 107);
            cv::line(image, ref, actual, color, 1, cv::LINE_AA);
            cv::circle(image, ref, 7, color, 1, cv::LINE_AA);
            cv::drawMarker(image, actual, color, cv::MARKER_CROSS, 7, 1, cv::LINE_AA);
            const auto label = ref + cv::Point{11, -7};
            cv::putText(image, item.id, label, cv::FONT_HERSHEY_SIMPLEX, 0.50, {255, 255, 255}, 3, cv::LINE_AA);
            cv::putText(image, item.id, label, cv::FONT_HERSHEY_SIMPLEX, 0.50, color, 1, cv::LINE_AA);
        }
    }
    cv::copyMakeBorder(image, image, landmarks ? 88 : 64, 0, 0, std::max(0, 620 - image.cols), cv::BORDER_CONSTANT,
                       cv::Scalar(250, 250, 250));
    cv::putText(image, status == "accepted" ? "Accepted alignment" :
                status == "needs_review" ? "Needs review - candidate only" : "No match",
                {14, 23}, cv::FONT_HERSHEY_SIMPLEX, 0.62, {28, 36, 46}, 1, cv::LINE_AA);
    cv::putText(image, "Reference walls", {14, 48}, cv::FONT_HERSHEY_SIMPLEX, 0.50, {173, 92, 23}, 1, cv::LINE_AA);
    cv::putText(image, "Moving walls", {175, 48}, cv::FONT_HERSHEY_SIMPLEX, 0.50, {34, 83, 219}, 1, cv::LINE_AA);
    cv::putText(image, "Same occupied cell", {317, 48}, cv::FONT_HERSHEY_SIMPLEX, 0.50, {115, 153, 21}, 1, cv::LINE_AA);
    if (landmarks) {
        cv::putText(image, "Fit points", {14, 72}, cv::FONT_HERSHEY_SIMPLEX, 0.50, {116, 40, 107}, 1, cv::LINE_AA);
        cv::putText(image, "Validation points", {175, 72}, cv::FONT_HERSHEY_SIMPLEX, 0.50, {20, 115, 192}, 1, cv::LINE_AA);
        cv::putText(image, "Circle: reference / cross: aligned", {317, 72},
                    cv::FONT_HERSHEY_SIMPLEX, 0.44, {28, 36, 46}, 1, cv::LINE_AA);
    }
    return image;
}

} // namespace obv
