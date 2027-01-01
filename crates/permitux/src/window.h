// The window and the questions, drawn with Qt Widgets. See window.cpp.
#pragma once

#include "rust/cxx.h"
#include <cstdint>

namespace permitux {

struct Backend;

/// Shows the window until it is closed and returns the exit status.
std::int32_t run_window(rust::Box<Backend> backend, rust::Str desktop_id);

/// Asks one question for the launcher. Returns whether the answer was yes.
bool run_prompt(rust::Str desktop_id, rust::Str kind, rust::Str title, rust::Str body);

/// Shows something else in the open window. May be called from any thread.
/// Returns false when there is no window any more.
bool deliver(rust::Str request);

} // namespace permitux
