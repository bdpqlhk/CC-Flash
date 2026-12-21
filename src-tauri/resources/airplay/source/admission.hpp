#pragma once
#include <string>

// One sender per explicitly opened viewing session. The caller synchronizes
// access; a disconnect never silently admits a different device into that view.
inline bool admit_source(std::string& admitted, const char* candidate, bool quiescing) {
    if (!candidate || !*candidate) return false;
    if (admitted.empty()) {
        if (quiescing) return false;
        admitted = candidate;
    }
    return admitted == candidate;
}
