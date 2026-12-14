#pragma once
#include <windows.h>
bool ProbeDxgiSoftwareOrLegacyGpu();
bool ReadStartupWatchdogExceededMs(DWORD threshold);
void StartWatchdog(bool flat);
void RecordFirstFrame();
