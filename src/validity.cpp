#include <cstdint>

struct _duckdb_vector;
using GetValidity = std::uint64_t *(*)(_duckdb_vector *);

// DuckDB 1.2 can throw from its C API for a constant NULL child. Call the
// original function pointer here so the exception never crosses a Rust frame.
extern "C" bool petgraph_can_read_validity(GetValidity get, _duckdb_vector *vector) noexcept {
    try {
        get(vector);
        return true;
    } catch (...) {
        return false;
    }
}
