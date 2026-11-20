// SPDX-License-Identifier: MIT
#pragma once
#include "setup.h"

#include <aclapi.h>
#include <sddl.h>
#include <winternl.h>

#include <filesystem>
#include <memory>
#include <vector>

namespace program_data {

struct Close { void operator()(void* h) const { CloseHandle(h); } };
struct Local { void operator()(void* p) const { LocalFree(p); } };
using Handle = std::unique_ptr<void, Close>;
using LocalBuffer = std::unique_ptr<void, Local>;
inline constexpr DWORD share = FILE_SHARE_READ | FILE_SHARE_WRITE;

[[noreturn]] inline void repair(const std::wstring& path, const wchar_t* reason, DWORD error)
{
    fail(std::wstring(reason) + L": " + path +
         L". Ask an administrator to review this location. To set aside Venera data, stop the collector and boot "
         L"capture, move the affected Venera entry to a backup location, then run Setup again", error);
}

inline LocalBuffer descriptor()
{
    PSECURITY_DESCRIPTOR sd = nullptr;
    if (!ConvertStringSecurityDescriptorToSecurityDescriptorW(
            L"O:BAG:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)",
            SDDL_REVISION_1, &sd, nullptr))
        fail(L"Preparing Venera data permissions failed");
    return LocalBuffer(sd);
}

inline bool trusted(PSID sid, bool system_parent = false)
{
    if (!sid || !IsValidSid(sid)) return false;
    if (IsWellKnownSid(sid, WinLocalSystemSid) || IsWellKnownSid(sid, WinBuiltinAdministratorsSid)) return true;
    if (!system_parent) return false;
    // NT SERVICE\TrustedInstaller can own Windows-managed ancestors.
    PSID installer = nullptr;
    if (!ConvertStringSidToSidW(L"S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464", &installer))
        fail(L"Preparing Windows folder verification failed");
    LocalBuffer free_installer(installer);
    return EqualSid(sid, installer);
}

inline void check_type(HANDLE handle, const std::wstring& path, bool directory)
{
    BY_HANDLE_FILE_INFORMATION info{};
    if (!GetFileInformationByHandle(handle, &info))
        repair(path, L"Checking the data entry failed", GetLastError());
    if (GetFileType(handle) != FILE_TYPE_DISK || (info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT) ||
        bool(info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) != directory || (!directory && info.nNumberOfLinks != 1))
        repair(path, L"Unexpected data entry type", ERROR_INVALID_DATA);
}

// A parent may allow creating peers (the standard ProgramData ACL does). Removal of children,
// replacement of the parent itself, and changes to its security descriptor require trusted principals.
enum class Policy { WindowsParent, VeneraParent, DiagnosticRoot, DiagnosticEntry };

inline void check_security(HANDLE handle, const std::wstring& path, bool directory, Policy policy)
{
    const bool windows_parent = policy == Policy::WindowsParent;
    const bool parent = windows_parent || policy == Policy::VeneraParent;
    PSID owner = nullptr;
    PACL acl = nullptr;
    PSECURITY_DESCRIPTOR sd = nullptr;
    const DWORD status = GetSecurityInfo(handle, SE_FILE_OBJECT, OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                                         &owner, nullptr, &acl, nullptr, &sd);
    LocalBuffer free_sd(sd);
    if (status) repair(path, L"Reading the data permissions failed", status);
    SECURITY_DESCRIPTOR_CONTROL control = 0;
    DWORD revision = 0;
    const auto bad = [&] { repair(path, L"Unexpected data ownership or permissions", ERROR_ACCESS_DENIED); };
    if (!GetSecurityDescriptorControl(sd, &control, &revision) || !trusted(owner, windows_parent) || !acl ||
        !IsValidAcl(acl) || (policy == Policy::DiagnosticRoot && !(control & SE_DACL_PROTECTED)))
        bad();

    bool system = false, admins = false;
    for (DWORD i = 0; i < acl->AceCount; ++i) {
        void* raw = nullptr;
        if (!GetAce(acl, i, &raw)) bad();
        const auto& header = *static_cast<const ACE_HEADER*>(raw);
        if (parent && ((header.AceFlags & INHERIT_ONLY_ACE) || header.AceType == ACCESS_DENIED_ACE_TYPE)) continue;
        if (header.AceType != ACCESS_ALLOWED_ACE_TYPE) bad();
        const auto& ace = *static_cast<const ACCESS_ALLOWED_ACE*>(raw);
        PSID sid = const_cast<DWORD*>(&ace.SidStart);
        DWORD mask = ace.Mask;
        GENERIC_MAPPING mapping{FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_GENERIC_EXECUTE, FILE_ALL_ACCESS};
        MapGenericMask(&mask, &mapping);
        if (parent) {
            // The volume root has no parent entry to delete.
            const DWORD replace = FILE_DELETE_CHILD | WRITE_DAC | WRITE_OWNER | (path.size() == 3 ? 0 : DELETE);
            if ((mask & replace) && !trusted(sid, windows_parent)) bad();
        } else {
            const BYTE flags = directory ? OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE : 0;
            if (!trusted(sid) || mask != FILE_ALL_ACCESS || (header.AceFlags & ~INHERITED_ACE) != flags) bad();
            system |= IsWellKnownSid(sid, WinLocalSystemSid);
            admins |= IsWellKnownSid(sid, WinBuiltinAdministratorsSid);
        }
    }
    if (!parent && (!system || !admins)) bad();
}

inline Handle open(const std::wstring& path, bool directory)
{
    // List access on directory handles participates in share checking and pins the name against deletion.
    const HANDLE h = CreateFileW(path.c_str(), READ_CONTROL | FILE_READ_ATTRIBUTES | (directory ? FILE_LIST_DIRECTORY : 0),
                                share | (directory ? 0 : FILE_SHARE_DELETE), nullptr, OPEN_EXISTING,
                                FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS, nullptr);
    if (h == INVALID_HANDLE_VALUE) repair(path, L"Opening the data entry failed", GetLastError());
    Handle result(h);
    check_type(h, path, directory);
    return result;
}

inline bool component(const std::wstring& name)
{
    return !name.empty() && name.back() != L'.' && name.back() != L' ' &&
           name.find_first_of(L"\\/:*?\"<>|") == std::wstring::npos;
}

inline Handle open_child(HANDLE parent, std::wstring name, const std::wstring& path,
                         PSECURITY_DESCRIPTOR sd = nullptr, bool allow_missing = false)
{
    const auto bytes = static_cast<USHORT>(name.size() * sizeof(wchar_t));
    UNICODE_STRING leaf{bytes, bytes, name.data()};
    OBJECT_ATTRIBUTES attrs;
    InitializeObjectAttributes(&attrs, &leaf, OBJ_CASE_INSENSITIVE, parent, sd);
    IO_STATUS_BLOCK io{};
    HANDLE h = nullptr;
    const auto status = NtCreateFile(&h, FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES | READ_CONTROL | SYNCHRONIZE,
                                     &attrs, &io, nullptr, FILE_ATTRIBUTE_NORMAL, share, sd ? FILE_OPEN_IF : FILE_OPEN,
                                     FILE_DIRECTORY_FILE | FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT,
                                     nullptr, 0);
    if (status < 0) {
        const auto error = RtlNtStatusToDosError(status);
        if (allow_missing && error == ERROR_FILE_NOT_FOUND) return {};
        repair(path, L"Opening the data directory failed", error);
    }
    Handle result(h);
    check_type(h, path, true);
    return result;
}

inline void check_contents(const std::wstring& path)
{
    namespace fs = std::filesystem;
    std::error_code ec;
    for (fs::directory_iterator it(path, ec), end; !ec && it != end; it.increment(ec)) {
        const auto& child = it->path().native();
        if (!component(it->path().filename().native())) repair(child, L"Unexpected data entry name", ERROR_INVALID_NAME);
        const bool directory = fs::is_directory(it->symlink_status(ec));
        if (ec) break;
        const auto handle = open(child, directory);
        check_security(handle.get(), child, directory, Policy::DiagnosticEntry);
        if (directory) check_contents(child);
    }
    if (ec) repair(path, L"Checking the directory contents failed", ec.value());
}

// Retain the parent chain while the guest and boot capture configuration use the diagnostic paths.
class Diagnostics {
public:
    explicit Diagnostics(const std::wstring& program_data)
    {
        if (program_data.size() < 4 || program_data[1] != L':' || program_data[2] != L'\\')
            fail(L"Select a local Windows ProgramData folder for diagnostics", ERROR_INVALID_NAME);
        const auto drive = program_data.substr(0, 3);
        if (GetDriveTypeW(drive.c_str()) != DRIVE_FIXED)
            fail(L"Select a local Windows ProgramData folder for diagnostics", ERROR_INVALID_DRIVE);
        std::vector<std::wstring> paths{drive};
        parents.push_back(open(drive, true));
        wchar_t resolved[MAX_PATH], fs[16];
        const auto length = GetFinalPathNameByHandleW(parents.back().get(), resolved, ARRAYSIZE(resolved), 0);
        if (!length || length >= ARRAYSIZE(resolved) || _wcsicmp(resolved, (L"\\\\?\\" + drive).c_str()) ||
            !GetVolumeInformationByHandleW(parents.back().get(), nullptr, 0, nullptr, nullptr, nullptr, fs, ARRAYSIZE(fs)) ||
            _wcsicmp(fs, L"NTFS"))
            fail(L"Select a ProgramData location on a local NTFS volume for diagnostics", ERROR_NOT_SUPPORTED);
        check_security(parents.back().get(), drive, true, Policy::WindowsParent);

        const auto root = program_data + L"\\Venera";
        for (size_t first = 3, last; first <= root.size(); first = last + 1) {
            last = root.find(L'\\', first);
            if (last == std::wstring::npos) last = root.size();
            const auto name = root.substr(first, last - first);
            const auto prefix = root.substr(0, last);
            if (!component(name)) fail(L"Checking the Windows ProgramData path failed", ERROR_INVALID_NAME);
            parents.push_back(open_child(parents.back().get(), name, prefix));
            check_security(parents.back().get(), prefix, true,
                           last == root.size() ? Policy::VeneraParent : Policy::WindowsParent);
            paths.push_back(prefix);
        }

        const auto sd = descriptor();
        const auto parent = parents.back().get();
        const auto history = root + L"\\DebugHistory";
        const auto capture = root + L"\\DebugCapture";
        const auto quarantine = root + L"\\DebugHistory.quarantine";
        const auto history_handle = open_child(parent, L"DebugHistory", history, sd.get());
        const auto capture_handle = open_child(parent, L"DebugCapture", capture, sd.get());
        const auto quarantine_handle = open_child(parent, L"DebugHistory.quarantine", quarantine, nullptr, true);
        // Relative opens anchor the chain even where Windows allows writing attributes on an empty directory.
        // NTFS requires an empty directory to set a name-surrogate reparse point.
        for (size_t i = 0; i < paths.size(); ++i) check_type(parents[i].get(), paths[i], true);
        verify(history_handle, history);
        verify(capture_handle, capture);
        verify(quarantine_handle, quarantine);
    }

private:
    std::vector<Handle> parents;

    static void verify(const Handle& leaf, const std::wstring& path)
    {
        if (!leaf) return;
        check_security(leaf.get(), path, true, Policy::DiagnosticRoot);
        check_contents(path);
    }
};

}  // namespace program_data
