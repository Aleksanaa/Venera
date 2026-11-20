#pragma once
#include "ntddk.h"
struct TestRecorderLog { bool active; };
using RECORDER_LOG = TestRecorderLog*;
extern TestRecorderLog TestStartupLog;
extern TestRecorderLog TestDefaultLog;
extern NTSTATUS TestRecorderCreateStatus;
struct RECORDER_LOG_CREATE_PARAMS { ULONG TotalBufferSize, ErrorPartitionSize; };
inline void RECORDER_LOG_CREATE_PARAMS_INIT(RECORDER_LOG_CREATE_PARAMS* params, const char*) { *params = {}; }
inline NTSTATUS WppRecorderLogCreate(RECORDER_LOG_CREATE_PARAMS*, RECORDER_LOG* log) {
    if (NT_SUCCESS(TestRecorderCreateStatus)) {
        TestStartupLog.active = true;
        *log = &TestStartupLog;
    }
    return TestRecorderCreateStatus;
}
inline RECORDER_LOG WppRecorderLogGetDefault() { return &TestDefaultLog; }
inline void WppRecorderLogDelete(RECORDER_LOG log) { log->active = false; }
