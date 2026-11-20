#pragma once
#include "ntddk.h"
struct EVENT_DESCRIPTOR { USHORT Id; UCHAR Version, Channel, Level, Opcode; USHORT Task; ULONGLONG Keyword; };
struct EVENT_DATA_DESCRIPTOR { const void* Ptr; ULONG Size; };
extern NTSTATUS TestRegistrationStatus;
extern REGHANDLE TestRegisteredHandle;
inline void EventDataDescCreate(EVENT_DATA_DESCRIPTOR* data, const void* ptr, ULONG size) { *data = {ptr, size}; }
inline NTSTATUS EtwRegister(const GUID*, void*, void*, REGHANDLE* handle) {
    *handle = TestRegisteredHandle = NT_SUCCESS(TestRegistrationStatus) ? 1 : 0;
    return TestRegistrationStatus;
}
inline void EtwUnregister(REGHANDLE handle) {
    if (handle == TestRegisteredHandle) TestRegisteredHandle = 0;
}
void EtwWrite(REGHANDLE, const EVENT_DESCRIPTOR*, void*, ULONG, EVENT_DATA_DESCRIPTOR*);
