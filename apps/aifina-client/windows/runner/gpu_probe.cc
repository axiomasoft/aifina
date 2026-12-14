#include "gpu_probe.h"
#include <dxgi1_2.h>
#include <d3d11.h>
#include <wrl/client.h>
#include <algorithm>


namespace {
constexpr wchar_t key[] = L"Software\\AiFina\\Renderer";
ULONGLONG started = GetTickCount64();
}

bool ProbeDxgiSoftwareOrLegacyGpu() {
  using Microsoft::WRL::ComPtr;
  ComPtr<IDXGIFactory1> factory;
  ComPtr<IDXGIAdapter1> adapter;
  DXGI_ADAPTER_DESC1 desc{};
  if (FAILED(CreateDXGIFactory1(IID_PPV_ARGS(&factory))) ||
      FAILED(factory->EnumAdapters1(0, &adapter)) ||
      FAILED(adapter->GetDesc1(&desc)) ||
      (desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE)) return true;
  D3D_FEATURE_LEVEL level{};
  return FAILED(D3D11CreateDevice(adapter.Get(), D3D_DRIVER_TYPE_UNKNOWN, nullptr, 0,
                                  nullptr, 0, D3D11_SDK_VERSION, nullptr, &level, nullptr))
      || level < D3D_FEATURE_LEVEL_11_0;
}

bool ReadStartupWatchdogExceededMs(DWORD threshold) {
  DWORD ms = 0, size = sizeof(ms);
  return RegGetValueW(HKEY_CURRENT_USER, key, L"FirstFrameMs", RRF_RT_REG_DWORD,
                      nullptr, &ms, &size) == ERROR_SUCCESS && ms > threshold;
}

void StartWatchdog(bool flat) {
  const DWORD renderer = flat ? 0 : 1;
  RegSetKeyValueW(HKEY_CURRENT_USER, key, L"Impeller", REG_DWORD, &renderer, sizeof(renderer));
  // An incomplete launch must also fail safe.
  const DWORD pending = MAXDWORD;
  RegSetKeyValueW(HKEY_CURRENT_USER, key, L"FirstFrameMs", REG_DWORD, &pending, sizeof(pending));
}

void RecordFirstFrame() {
  const DWORD ms = static_cast<DWORD>(std::min<ULONGLONG>(GetTickCount64() - started, MAXDWORD));
  RegSetKeyValueW(HKEY_CURRENT_USER, key, L"FirstFrameMs", REG_DWORD, &ms, sizeof(ms));
}
