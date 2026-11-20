#include "logging.h"
#include <evntprov.h>
#include <wpprecorder.h>
#include <cassert>
#include <string>
#include <vector>

UCHAR TestIrql = 0;
NTSTATUS TestRegistrationStatus = 0;
REGHANDLE TestRegisteredHandle = 0;
NTSTATUS TestRecorderCreateStatus = 0;
TestRecorderLog TestStartupLog{false};
TestRecorderLog TestDefaultLog{true};

struct Payload {
    ULONGLONG instance, sequence, time;
    USHORT event;
    UCHAR version, level;
    ULONG line;
    NTSTATUS status;
    std::string function, message;
};
static std::vector<Payload> delivered, startup, fallback;

template <typename T>
static T ReadField(const EVENT_DATA_DESCRIPTOR& field) {
    assert(field.Size == sizeof(T));
    T value;
    std::memcpy(&value, field.Ptr, sizeof(value));
    return value;
}

static std::string ReadString(const EVENT_DATA_DESCRIPTOR& field) {
    const auto* text = static_cast<const char*>(field.Ptr);
    assert(field.Size > 0 && text[field.Size - 1] == '\0');
    return std::string(text, field.Size - 1);
}

void EtwWrite(REGHANDLE handle, const EVENT_DESCRIPTOR* event, void*, ULONG count, EVENT_DATA_DESCRIPTOR* data) {
    assert(handle != 0 && handle == TestRegisteredHandle && count == 10);
    Payload payload{ReadField<ULONGLONG>(data[0]), ReadField<ULONGLONG>(data[1]), ReadField<ULONGLONG>(data[2]),
        ReadField<USHORT>(data[3]), ReadField<UCHAR>(data[4]), ReadField<UCHAR>(data[5]),
        ReadField<ULONG>(data[6]), ReadField<NTSTATUS>(data[7]), ReadString(data[8]), ReadString(data[9])};
    assert(event->Id == payload.event && event->Version == payload.version && event->Level == payload.level);
    assert(event->Channel == 0 && event->Opcode == 0 && event->Task == 0 && event->Keyword == 1);
    delivered.push_back(payload);
}

void RecorderEvent(UCHAR recorderLevel, int, RECORDER_LOG log, const char*,
    ULONGLONG instance, ULONGLONG sequence, ULONGLONG time, USHORT event, UCHAR version,
    UCHAR level, ULONG line, NTSTATUS status, const char* function, const char* message) {
    assert(log == &TestStartupLog || log == &TestDefaultLog);
    assert(log->active && recorderLevel == level);
    (log == &TestStartupLog ? startup : fallback).push_back(
        {instance, sequence, time, event, version, level, line, status, function, message});
}

static void Expect(const Payload& payload, ULONGLONG sequence, USHORT event, UCHAR level, NTSTATUS status,
                   const char* function, const char* message) {
    assert(payload.instance == 42 && payload.sequence == sequence && payload.time == 134393633912317080);
    assert(payload.event == event && payload.version == 1 && payload.level == level && payload.line == 0);
    assert(payload.status == status && payload.function == function && payload.message == message);
}

static void ExpectInitialization(const Payload& payload, ULONGLONG sequence, UCHAR level, NTSTATUS status) {
    Expect(payload, sequence, 2, level, status, "DriverEntry", "Venera kernel initialization");
}

static void ExpectRegistration(const Payload& payload, ULONGLONG sequence, UCHAR level, NTSTATUS status) {
    Expect(payload, sequence, 3, level, status, "DxgkInitialize", "Display driver registration");
}

static void ExpectUnload(const Payload& payload, ULONGLONG sequence) {
    Expect(payload, sequence, 4, 4, 0, "DriverUnload", "Venera kernel unload");
}

int main() {
    VeneraLogInitialize(nullptr, nullptr);
    assert(TestStartupLog.active && TestRegisteredHandle == 1);
    TestIrql = 3;
    VeneraLogResult(0);
    TestIrql = 2;
    VeneraLogResult(-5);
    TestIrql = 0;
    VeneraLogCleanup(nullptr);
    assert(delivered.size() == 4 && startup.size() == 3 && fallback.empty());
    ExpectInitialization(delivered[0], 1, 4, 0);
    ExpectInitialization(startup[0], 1, 4, 0);
    ExpectRegistration(delivered[1], 2, 4, 0);
    ExpectRegistration(delivered[2], 3, 2, -5);
    ExpectRegistration(startup[1], 3, 2, -5);
    ExpectUnload(delivered[3], 4);
    ExpectUnload(startup[2], 4);
    assert(!TestStartupLog.active && TestDefaultLog.active && TestRegisteredHandle == 0);

    TestRecorderCreateStatus = -1;
    VeneraLogInitialize(nullptr, nullptr);
    VeneraLogResult(0);
    VeneraLogCleanup(nullptr);
    assert(delivered.size() == 7 && startup.size() == 3 && fallback.size() == 3);
    ExpectInitialization(delivered[4], 5, 4, 0);
    ExpectInitialization(fallback[0], 5, 4, 0);
    ExpectRegistration(delivered[5], 6, 4, 0);
    ExpectRegistration(fallback[1], 6, 4, 0);
    ExpectUnload(delivered[6], 7);
    ExpectUnload(fallback[2], 7);
    assert(!TestStartupLog.active && TestDefaultLog.active && TestRegisteredHandle == 0);

    TestRegistrationStatus = -7;
    VeneraLogInitialize(nullptr, nullptr);
    VeneraLogCleanup(nullptr);
    assert(delivered.size() == 7 && startup.size() == 3 && fallback.size() == 5);
    ExpectInitialization(fallback[3], 8, 2, -7);
    ExpectUnload(fallback[4], 9);
    assert(TestDefaultLog.active && TestRegisteredHandle == 0);
}
