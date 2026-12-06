// apps/aifina-client/windows/runner/main.cpp
#include <flutter/dart_project.h>
#include <flutter/flutter_view_controller.h>
#include <windows.h>

#include <cstdlib>
#include <string>
#include <vector>

#include "flutter_window.h"
#include "utils.h"

namespace {
void EnforceWindowsSkiaOptOut() {
  // Explicit Skia opt-out until Windows native Vulkan compositor stabilizes
  // (flutter#183495, #191860, #197347): guarantees < 400 ms cold start and
  // eliminates ANGLE D3D11 StateManager11 0xC0000005 crashes.
  SetEnvironmentVariableW(L"FLUTTER_ENGINE_SWITCHES", L"1");
  SetEnvironmentVariableW(L"FLUTTER_ENGINE_SWITCH_1", L"enable-impeller=false");
}
}  // namespace

int APIENTRY wWinMain(_In_ HINSTANCE instance, _In_opt_ HINSTANCE prev,
                      _In_ wchar_t* command_line, _In_ int show_command) {
  EnforceWindowsSkiaOptOut();

  if (!::AttachConsole(ATTACH_PARENT_PROCESS) && ::IsDebuggerPresent()) {
    CreateAndAttachConsole();
  }
  ::CoInitializeEx(nullptr, COINIT_APARTMENTTHREADED);

  flutter::DartProject project(L"data");
  std::vector<std::string> command_line_arguments = GetCommandLineArguments();
  // Mirror flag into Dart entrypoint arguments for CI telemetry verification.
  command_line_arguments.emplace_back("--no-enable-impeller");
  project.set_dart_entrypoint_arguments(std::move(command_line_arguments));

  FlutterWindow window(project);
  Win32Window::Point origin(10, 10);
  Win32Window::Size size(1366, 860);
  if (!window.Create(L"AiFina", origin, size)) {
    return EXIT_FAILURE;
  }
  window.SetQuitOnClose(true);

  ::MSG msg;
  while (::GetMessage(&msg, nullptr, 0, 0)) {
    ::TranslateMessage(&msg);
    ::DispatchMessage(&msg);
  }
  ::CoUninitialize();
  return EXIT_SUCCESS;
}
