// apps/aifina-client/windows/runner/main.cpp
#include <flutter/dart_project.h>
#include <flutter/flutter_view_controller.h>
#include <windows.h>

#include <cstdlib>
#include <string>
#include <vector>

#include "flutter_window.h"
#include "utils.h"

#include <algorithm>
#include "gpu_probe.h"

int APIENTRY wWinMain(_In_ HINSTANCE instance, _In_opt_ HINSTANCE prev,
                      _In_ wchar_t* command_line, _In_ int show_command) {
  if (!::AttachConsole(ATTACH_PARENT_PROCESS) && ::IsDebuggerPresent()) {
    CreateAndAttachConsole();
  }
  ::CoInitializeEx(nullptr, COINIT_APARTMENTTHREADED);

  flutter::DartProject project(L"data");
  std::vector<std::string> command_line_arguments = GetCommandLineArguments();
  const bool flat = GetSystemMetrics(SM_REMOTESESSION) ||
      std::find(command_line_arguments.begin(), command_line_arguments.end(), "--skia") !=
          command_line_arguments.end() ||
      ReadStartupWatchdogExceededMs(1200) || ProbeDxgiSoftwareOrLegacyGpu();
  project.set_impeller_switch(flat ? flutter::ImpellerSwitch::Disabled
                                  : flutter::ImpellerSwitch::Enabled);
  if (flat) command_line_arguments.emplace_back("--aifina-effect-tier=flat");
  StartWatchdog(flat);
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
