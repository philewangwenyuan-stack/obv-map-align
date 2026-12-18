#include "registration.hpp"
#include "landmarks.hpp"

#include <opencv2/imgcodecs.hpp>
#include <opencv2/core/utility.hpp>

#include <yaml-cpp/yaml.h>
#include <algorithm>
#include <charconv>
#include <cmath>
#include <cstdlib>
#include <fstream>
#include <iomanip>
#include <iostream>
#include <locale>
#include <map>
#include <sstream>
#include <stdexcept>

namespace {

using obv::Grid;
using obv::Pose;
namespace fs = std::filesystem;
using Options = std::map<std::string, std::vector<std::string>>;

constexpr double degrees = 180 / 3.14159265358979323846;

int solver_threads() {
    const char* setting = std::getenv("OBV_SOLVER_THREADS");
    if (!setting) return std::clamp(cv::getNumberOfCPUs(), 1, 8);
    const std::string_view text(setting);
    int threads = 0;
    const auto end = text.data() + text.size();
    const auto parsed = std::from_chars(text.data(), end, threads);
    if (parsed.ec != std::errc{} || parsed.ptr != end || threads < 1 || threads > 64)
        throw std::runtime_error("OBV_SOLVER_THREADS must be an integer from 1 to 64");
    return threads;
}

void usage() {
    std::cout << R"(HDM occupancy grid alignment (metres, radians, +yaw counterclockwise)

obv-map-align place --pgm FILE --yaml FILE --slam-obv X Y YAW [--json FILE]
obv-map-align align --reference-pgm FILE --reference-yaml FILE
  --moving-pgm FILE --moving-yaml FILE
  (--reference-slam-obv X Y YAW | --reference-grid-obv X Y YAW)
  [--moving-slam-obv X Y YAW | --moving-grid-obv X Y YAW]
  [--config FILE] [--wall-tolerance METRES] [--equal-wall-weights]
  --json FILE --overlay FILE.png

  The reference and moving grid poses refer to their PGM lower-left corners.
  An initial moving pose supplies the baseline for dx/dy/dyaw. Use a grid pose
  of 0 0 0 if the viewer currently has the moving grid's lower-left at OBV zero.
  Exit codes: 0 accepted/placed, 2 needs review, 3 no match, 1 error.
)";
}

Options parse(int argc, char** argv, const std::map<std::string, int>& spec) {
    Options options;
    for (int i = 2; i < argc;) {
        const std::string key = argv[i++];
        const auto available = spec.find(key);
        if (available == spec.end()) throw std::runtime_error("Unknown option " + key);
        auto [option, inserted] = options.try_emplace(key);
        if (!inserted) throw std::runtime_error("Duplicate option " + key);
        for (int value = 0; value < available->second; ++value) {
            if (i == argc || std::string_view(argv[i]).starts_with("--"))
                throw std::runtime_error("Missing argument for " + key);
            option->second.push_back(argv[i++]);
        }
    }
    return options;
}

const std::string& required(const Options& options, const std::string& key) {
    const auto it = options.find(key);
    if (it == options.end()) throw std::runtime_error("Missing option " + key);
    return it->second.front();
}

double number(const std::string& text) {
    std::istringstream stream(text);
    stream.imbue(std::locale::classic());
    double value;
    if (!(stream >> value) || stream.peek() != EOF || !std::isfinite(value))
        throw std::runtime_error("Expected a finite number: " + text);
    return value;
}

std::optional<Pose> pose_arg(const Options& options, const std::string& key) {
    const auto it = options.find(key);
    if (it == options.end()) return std::nullopt;
    const auto& xyz = it->second;
    return Pose{{number(xyz[0]), number(xyz[1])}, number(xyz[2])};
}

std::optional<Pose> grid_arg(const Grid& grid, const Options& options, const std::string& prefix) {
    const auto slam = pose_arg(options, "--" + prefix + "-slam-obv");
    const auto raster = pose_arg(options, "--" + prefix + "-grid-obv");
    if (slam && raster) throw std::runtime_error("Specify one " + prefix + " OBV pose");
    if (slam) return obv::compose(*slam, grid.grid_in_slam);
    return raster;
}

std::string pose_json(const std::optional<Pose>& pose) {
    if (!pose) return "null";
    std::ostringstream json;
    json.imbue(std::locale::classic());
    json << std::setprecision(12) << "{\"x_m\": " << pose->origin.x << ", \"y_m\": "
         << pose->origin.y << ", \"yaw_rad\": " << pose->yaw << ", \"yaw_deg\": " << pose->yaw * degrees << "}";
    return json.str();
}

std::string delta_json(const std::optional<Pose>& delta) {
    if (!delta) return "null";
    std::ostringstream json;
    json.imbue(std::locale::classic());
    json << std::setprecision(12) << "{\"dx_m\": " << delta->origin.x << ", \"dy_m\": "
         << delta->origin.y << ", \"dyaw_rad\": " << delta->yaw << ", \"dyaw_deg\": " << delta->yaw * degrees << "}";
    return json.str();
}

void check_output(const fs::path& path, const Options& options) {
    if (fs::exists(path) && !fs::is_regular_file(path)) throw std::runtime_error("Output must be a file");
    for (const auto& [key, values] : options) {
        if (!std::string_view(key).ends_with("-pgm") && !std::string_view(key).ends_with("-yaml") &&
            key != "--pgm" && key != "--yaml" && key != "--config") continue;
        if (fs::exists(path) && fs::equivalent(path, fs::u8path(values.front())))
            throw std::runtime_error("Output path would overwrite an input");
    }
}

void write_file(const fs::path& path, const char* data, std::size_t size) {
    if (path.has_parent_path()) fs::create_directories(path.parent_path());
    std::ofstream output(path, std::ios::binary);
    output.exceptions(std::ios::badbit | std::ios::failbit);
    output.write(data, static_cast<std::streamsize>(size));
    output.close();
}

bool worker_mode = false;

void report(const Options& options, const std::string& json) {
    if (const auto it = options.find("--json"); it != options.end()) {
        const auto path = fs::u8path(it->second.front());
        check_output(path, options);
        write_file(path, json.data(), json.size());
    }
    if (!worker_mode) std::cout << json;
}

int place(int argc, char** argv) {
    const auto options = parse(argc, argv, {{"--pgm", 1}, {"--yaml", 1}, {"--slam-obv", 3}, {"--json", 1}});
    const auto grid = obv::load_grid(fs::u8path(required(options, "--pgm")), fs::u8path(required(options, "--yaml")));
    const auto slam = pose_arg(options, "--slam-obv");
    if (!slam) throw std::runtime_error("Missing --slam-obv");
    const auto raster = obv::compose(*slam, grid.grid_in_slam);
    std::ostringstream json;
    json.imbue(std::locale::classic());
    json << std::boolalpha << std::setprecision(12)
         << "{\n  \"status\": \"placed\",\n  \"grid_pose_in_obv\": " << pose_json(raster)
         << ",\n  \"slam_origin_in_obv\": " << pose_json(slam)
         << ",\n  \"yaml_image_name_mismatch\": " << grid.image_name_mismatch
         << ",\n  \"corners_in_obv_m\": [";
    const auto corners = obv::corners(grid, raster);
    for (std::size_t i = 0; i < corners.size(); ++i) {
        if (i) json << ", ";
        json << "[" << corners[i].x << ", " << corners[i].y << "]";
    }
    json << "]\n}\n";
    report(options, json.str());
    return 0;
}

void landmark_json(std::ostringstream& json, const obv::LandmarkQuality& quality, const obv::AlignmentConfig& config) {
    const auto value = [&](std::optional<double> number) {
        if (number) json << *number; else json << "null";
    };
    json << "{\n    \"fit_rmse_limit_m\": " << config.fit_rmse_limit
         << ",\n    \"validation_error_limit_m\": " << config.validation_max_limit
         << ",\n    \"fit_rmse_m\": ";
    value(quality.fit_rmse);
    json << ",\n    \"validation_rmse_m\": ";
    value(quality.validation_rmse);
    json << ",\n    \"validation_max_m\": ";
    value(quality.validation_max);
    json << ",\n    \"pairs\": [";
    for (const auto& p : quality.errors) {
        if (&p != &quality.errors.front()) json << ',';
        const auto d = p.aligned - p.reference;
        json << "\n      {\"id\": \"" << p.id << "\", \"kind\": \"" << p.kind
             << "\", \"role\": \"" << (p.validation ? "validation" : "fit")
             << "\", \"fit_weight\": " << p.weight
             << ", \"reference_grid_m\": [" << p.reference.x << ", " << p.reference.y
             << "], \"aligned_grid_m\": [" << p.aligned.x << ", " << p.aligned.y
             << "], \"dx_m\": " << d.x << ", \"dy_m\": " << d.y << ", \"error_m\": " << cv::norm(d) << "}";
    }
    json << "\n    ]\n  }";
}

struct ReferenceCache {
    std::string key;
    Grid grid;
    obv::ReferenceFields fields;
};

int align(int argc, char** argv, ReferenceCache* cache = nullptr, const std::string& key = {}) {
    const auto options = parse(argc, argv, {{"--reference-pgm", 1}, {"--reference-yaml", 1},
        {"--moving-pgm", 1}, {"--moving-yaml", 1}, {"--reference-slam-obv", 3}, {"--reference-grid-obv", 3},
        {"--moving-slam-obv", 3}, {"--moving-grid-obv", 3}, {"--wall-tolerance", 1},
        {"--equal-wall-weights", 0}, {"--overlay", 1}, {"--json", 1}, {"--config", 1}});
    const auto json_path = fs::u8path(required(options, "--json"));
    const auto overlay_path = fs::u8path(required(options, "--overlay"));
    if (overlay_path.extension() != ".png") throw std::runtime_error("Overlay file must end in .png");
    if (fs::weakly_canonical(json_path) == fs::weakly_canonical(overlay_path) ||
        (fs::exists(json_path) && fs::exists(overlay_path) && fs::equivalent(json_path, overlay_path)))
        throw std::runtime_error("JSON and overlay must use different paths");
    check_output(json_path, options);
    check_output(overlay_path, options);
    Grid reference;
    if (cache && cache->key == key) {
        reference = cache->grid;
    } else {
        reference = obv::load_grid(fs::u8path(required(options, "--reference-pgm")),
                                   fs::u8path(required(options, "--reference-yaml")));
        if (cache) *cache = ReferenceCache{key, reference, {}};
    }
    const auto moving = obv::load_grid(fs::u8path(required(options, "--moving-pgm")),
                                      fs::u8path(required(options, "--moving-yaml")));
    const auto anchor = grid_arg(reference, options, "reference");
    if (!anchor) throw std::runtime_error("Supply the reference anchor in OBV");
    const auto initial = grid_arg(moving, options, "moving");
    auto config = options.contains("--config") ?
        obv::load_alignment_config(fs::u8path(required(options, "--config"))) : obv::AlignmentConfig{};
    if (options.contains("--equal-wall-weights")) {
        if (config.mode == obv::AlignmentMode::landmarks)
            throw std::runtime_error("--equal-wall-weights conflicts with landmark mode");
        config.mode = obv::AlignmentMode::equal_walls;
    }
    if (options.contains("--wall-tolerance")) config.wall_tolerance = number(required(options, "--wall-tolerance"));
    if (config.wall_tolerance <= 0) throw std::runtime_error("Wall tolerance must be positive");
    if (config.mode == obv::AlignmentMode::automatic) {
        const auto area = [](const Grid& g) {
            return (g.cells.cols * g.resolution) * (g.cells.rows * g.resolution);
        };
        config.mode = area(reference) >= 4 * area(moving) ? obv::AlignmentMode::partial_overlap :
                                                            obv::AlignmentMode::interior_weighted;
    }
    std::optional<Pose> seed;
    if (initial) seed.emplace(obv::compose(obv::inverse(*anchor), *initial));
    if (worker_mode && std::getenv("ALGO_PROGRESS")) std::cout << "matching" << std::endl;
    const auto match = [&] {
        switch (config.mode) {
            case obv::AlignmentMode::landmarks: return obv::align_landmarks(reference, moving, config);
            case obv::AlignmentMode::partial_overlap:
                return obv::align_partial(reference, moving, seed, config.wall_tolerance,
                                          cache ? &cache->fields : nullptr);
            default:
                return obv::align_maps(reference, moving, seed, config.wall_tolerance,
                    config.mode == obv::AlignmentMode::equal_walls ? 0 : config.interior_weight);
        }
    }();
    std::optional<Pose> candidate, centre, delta, slam_candidate;
    if (match.candidate_in_reference) {
        candidate = obv::compose(*anchor, *match.candidate_in_reference);
        const cv::Point2d half_size{moving.cells.cols * moving.resolution / 2,
                                   moving.cells.rows * moving.resolution / 2};
        centre = obv::compose(*candidate, {half_size, 0});
        if (initial) delta = obv::correction(*initial, *candidate);
        slam_candidate = obv::compose(*candidate, obv::inverse(moving.grid_in_slam));
    }
    const bool accepted = match.status == "accepted";
    const auto& q = match.quality;
    std::ostringstream json;
    json.imbue(std::locale::classic());
    json << std::boolalpha << std::setprecision(12)
         << "{\n  \"status\": \"" << match.status << "\","
         << "\n  \"mode\": \"" << obv::mode_name(config.mode) << "\","
         << "\n  \"reference_grid_pose_in_obv\": " << pose_json(anchor)
         << ",\n  \"moving_initial_grid_pose_in_obv\": " << pose_json(initial)
         << ",\n  \"aligned_grid_pose_in_obv\": " << pose_json(accepted ? candidate : std::nullopt)
         << ",\n  \"aligned_image_center_in_obv\": " << pose_json(accepted ? centre : std::nullopt)
         << ",\n  \"correction_in_obv\": " << delta_json(accepted ? delta : std::nullopt)
         << ",\n  \"candidate_grid_pose_in_obv\": " << pose_json(candidate)
         << ",\n  \"candidate_image_center_in_obv\": " << pose_json(centre)
         << ",\n  \"candidate_correction_in_obv\": " << delta_json(delta)
         << ",\n  \"candidate_slam_origin_in_obv\": " << pose_json(slam_candidate)
         << ",\n  \"reference_yaml_image_name_mismatch\": " << reference.image_name_mismatch
         << ",\n  \"moving_yaml_image_name_mismatch\": " << moving.image_name_mismatch
         << ",\n  \"wall_tolerance_m\": " << config.wall_tolerance
         << ",\n  \"interior_objective_weight\": " << match.interior_objective_weight
         << ",\n  \"matched_reference_roi\": ";
    if (match.reference_crop) {
        const auto crop = *match.reference_crop;
        const auto crop_pose = obv::compose(*anchor, {cv::Point2d(crop.tl()) * reference.resolution, 0});
        json << "{\"column\": " << crop.x << ", \"row_from_bottom\": " << crop.y
             << ", \"width\": " << crop.width << ", \"height\": " << crop.height
             << ", \"grid_pose_in_obv\": " << pose_json(crop_pose) << "}";
    } else {
        json << "null";
    }
    json << ",\n  \"quality\": ";
    if (candidate && !match.landmarks) {
        json << "{\n    \"score\": " << q.score << ",\n    \"runner_up_score\": ";
        if (q.runner_up_score) json << *q.runner_up_score; else json << "null";
        if (q.moving_free_space_agreement)
            json << ",\n    \"moving_free_space_agreement\": " << *q.moving_free_space_agreement;
        json << ",\n    \"moving_wall_match\": " << q.moving_wall_match
             << ",\n    \"reference_wall_match\": " << q.reference_wall_match
             << ",\n    \"moving_wall_observed\": " << q.moving_wall_observed
             << ",\n    \"reference_wall_observed\": " << q.reference_wall_observed
             << ",\n    \"observed_overlap\": " << q.observed_overlap
             << ",\n    \"occupied_free_conflict\": " << q.occupied_free_conflict
             << ",\n    \"supported_2m_tiles\": " << q.supported_tiles
             << ",\n    \"interior\": ";
        if (q.interior) {
            const auto& interior = *q.interior;
            json << "{\n      \"moving_wall_match\": " << interior.moving_wall_match
                 << ",\n      \"reference_wall_match\": " << interior.reference_wall_match
                 << ",\n      \"moving_wall_coverage\": " << interior.moving_wall_coverage
                 << ",\n      \"reference_wall_coverage\": " << interior.reference_wall_coverage
                 << ",\n      \"supported_2m_tiles\": " << interior.supported_tiles << "\n    }";
        } else {
            json << "null";
        }
        json << "\n  }";
    } else {
        json << "null";
    }
    json << ",\n  \"landmark_quality\": ";
    if (match.landmarks) landmark_json(json, *match.landmarks, config); else json << "null";
    json << ",\n  \"review_reasons\": [";
    for (std::size_t i = 0; i < match.reasons.size(); ++i) {
        if (i) json << ", ";
        json << '"' << match.reasons[i] << '"';
    }
    json << "]\n}\n";
    std::vector<unsigned char> png;
    if (worker_mode && std::getenv("ALGO_PROGRESS")) std::cout << "overlay" << std::endl;
    if (!cv::imencode(".png", obv::overlay(reference, moving, match.candidate_in_reference,
                                           match.status, match.landmarks, match.reference_crop), png))
        throw std::runtime_error("Unable to encode overlay");
    write_file(overlay_path, reinterpret_cast<const char*>(png.data()), png.size());
    report(options, json.str());
    return accepted ? 0 : match.status == "needs_review" ? 2 : 3;
}

// Private pipe protocol: a JSON array of strings, then one status line.
// Files are scoped to one Rust job. Only decoded reference data survives.
int worker() {
    worker_mode = true;
    cv::setNumThreads(solver_threads());
    ReferenceCache reference;
    std::string line;
    while (std::getline(std::cin, line)) {
        try {
            auto args = YAML::Load(line).as<std::vector<std::string>>();
            if (args.size() < 3 || (args[1] != "align" && args[1] != "place"))
                throw std::runtime_error("Invalid worker command");
            std::vector<char*> argv;
            for (auto& arg : args) argv.push_back(arg.data());
            const auto argc = static_cast<int>(argv.size());
            const bool cacheable = args[1] == "align" && !args[0].empty();
            const bool hit = cacheable && reference.key == args[0];
            const int status = args[1] == "place" ? place(argc, argv.data()) :
                align(argc, argv.data(), cacheable ? &reference : nullptr, args[0]);
            std::cout << status << ' ' << (cacheable ? (hit ? "hit" : "miss") : "off") << std::endl;
        } catch (const std::exception& error) {
            std::string message(error.what());
            std::replace(message.begin(), message.end(), '\n', ' ');
            std::replace(message.begin(), message.end(), '\r', ' ');
            std::cout << "1 obv-map-align: " << message << std::endl;
        }
    }
    return 0;
}

} // namespace

int main(int argc, char** argv) {
    try {
        const std::string_view command = argc >= 2 ? argv[1] : "--help";
        if (command == "--help" || command == "-h" || (argc == 3 && std::string_view(argv[2]) == "--help")) {
            usage();
            return 0;
        }
        if (command == "worker") return worker();
        if (command == "place") return place(argc, argv);
        if (command == "align") {
            cv::setNumThreads(solver_threads());
            return align(argc, argv);
        }
        throw std::runtime_error("Expected place or align");
    } catch (const std::exception& error) {
        std::cerr << "obv-map-align: " << error.what() << '\n';
        return 1;
    }
}
