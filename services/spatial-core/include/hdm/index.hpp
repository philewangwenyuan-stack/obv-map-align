#pragma once
#include <hdm/spatial.hpp>
#include <filesystem>

namespace hdm {
// Build into a new private path. Promote it only after successful completion.
void build(const char* input, const char* cache, int edge);
// The result directory must be private and writable by the caller.
void query(const char* cache, int level, const Box& roi, const std::filesystem::path& output_dir);
}
