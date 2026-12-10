// SPDX-License-Identifier: GPL-3.0-or-later
// Linux stub for iDroid's Android AImageReader/AHardwareBuffer display_out.hpp.
// On Debian Linux, gpu-host runs without --display and frames flow through
// ikernel's panel link (127.0.0.1:27042) to xnu-wayland-display.
#pragma once

#include <cstdint>
#include <string>
#include <unordered_map>

#ifndef __ANDROID__
extern "C" __attribute__((weak)) void rvg_android_set_native_window(void*) {}
#endif

class DisplayOut {
 public:
  explicit DisplayOut(void (*say)(const char* fmt, ...)) : say_(say) {}

  bool start(uint32_t, uint32_t, const std::string&) {
    if (say_) say_("the display: --display relay is not used on Linux; using panel link");
    return false;
  }

  void* window() const { return nullptr; }
  uint32_t width() const { return 0; }
  uint32_t height() const { return 0; }
  bool showing() const { return false; }
  uint64_t drawn() const { return 0; }
  bool wait_drawn(uint64_t, int) const { return false; }
  void note_presented() {}

 private:
  void (*say_)(const char* fmt, ...) = nullptr;
};
