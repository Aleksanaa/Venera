// SPDX-License-Identifier: MIT
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <msiquery.h>
#include <newdev.h>
#include <setupapi.h>
#include <shlobj.h>

#include <cwchar>
#include <cstring>
#include <iterator>
#include <new>
#include <string>

// The MinGW import library exposes these Vista APIs; its headers omit the declarations.
extern "C" WINSETUPAPI BOOL WINAPI SetupGetInfDriverStoreLocationW(
    PCWSTR, PSP_ALTPLATFORM_INFO, PCWSTR, PWSTR, DWORD, PDWORD);
extern "C" WINSETUPAPI BOOL WINAPI SetupGetInfPublishedNameW(PCWSTR, PWSTR, DWORD, PDWORD);

namespace {

constexpr auto infName = L"viosock.inf";
constexpr auto catName = L"viosock.cat";
constexpr auto valueName = L"DriverPackage";
constexpr const wchar_t *payload[] = {
    infName, catName, L"viosock.sys", L"viosocklib_x64.dll",
    L"viosocklib_x86.dll", L"viosockwspsvc.exe",
};

struct Failure {
    const wchar_t *step;
    DWORD code;
};

[[noreturn]] void fail(const wchar_t *step, DWORD code) { throw Failure{step, code}; }
[[noreturn]] void lastError(const wchar_t *step) { fail(step, GetLastError()); }

void log(MSIHANDLE msi, const wchar_t *text, DWORD code = ERROR_SUCCESS,
         INSTALLMESSAGE kind = INSTALLMESSAGE_INFO) noexcept {
    wchar_t message[320];
    if (code != ERROR_SUCCESS)
        std::swprintf(message, std::size(message), L"VirtIO Socket Transport: %ls (0x%08lX).", text, code);
    else
        std::swprintf(message, std::size(message), L"VirtIO Socket Transport: %ls.", text);
    if (MSIHANDLE record = MsiCreateRecord(1)) {
        MsiRecordSetStringW(record, 0, L"[1]");
        MsiRecordSetStringW(record, 1, message);
        MsiProcessMessage(msi, kind, record);
        MsiCloseHandle(record);
    }
}

bool same(const wchar_t *a, const wchar_t *b) {
    return CompareStringOrdinal(a, -1, b, -1, TRUE) == CSTR_EQUAL;
}

bool missing(DWORD code) { return code == ERROR_FILE_NOT_FOUND || code == ERROR_PATH_NOT_FOUND; }

std::wstring property(MSIHANDLE msi, const wchar_t *name) {
    wchar_t buffer[MAX_PATH] = {};
    DWORD length = std::size(buffer);
    const auto result = MsiGetPropertyW(msi, name, buffer, &length);
    if (result != ERROR_SUCCESS) fail(name, result);
    if (!length) fail(name, ERROR_INVALID_DATA);
    return buffer;
}

// The directory IDs in the MSI resolve this path under ProgramFiles64Folder.
std::wstring sourceRoot(MSIHANDLE msi) {
    const auto supplied = property(msi, L"CustomActionData");
    PWSTR folder = nullptr;
    const auto result = SHGetKnownFolderPath(FOLDERID_ProgramFilesX64, KF_FLAG_DEFAULT, nullptr, &folder);
    if (FAILED(result)) fail(L"SHGetKnownFolderPath", static_cast<DWORD>(result));
    struct FreeFolder { PWSTR p; ~FreeFolder() { CoTaskMemFree(p); } } freeFolder{folder};
    std::wstring root = std::wstring(folder) + L"\\Venera\\VirtIO Socket Transport\\";
    if (!same(supplied.c_str(), (root + infName).c_str())) fail(L"CustomActionData path", ERROR_INVALID_NAME);
    return root;
}

struct File {
    HANDLE handle = INVALID_HANDLE_VALUE;
    File() = default;
    File(const File &) = delete;
    File &operator=(const File &) = delete;
    ~File() { if (handle != INVALID_HANDLE_VALUE) CloseHandle(handle); }

    BY_HANDLE_FILE_INFORMATION info() const {
        BY_HANDLE_FILE_INFORMATION result{};
        if (!GetFileInformationByHandle(handle, &result)) lastError(L"GetFileInformationByHandle");
        return result;
    }

    void open(const std::wstring &path, bool directory = false, bool store = false) {
        const DWORD share = FILE_SHARE_READ | (store ? FILE_SHARE_WRITE | FILE_SHARE_DELETE : 0);
        handle = CreateFileW(path.c_str(), directory ? FILE_READ_ATTRIBUTES : GENERIC_READ,
                             share, nullptr, OPEN_EXISTING,
                             FILE_FLAG_OPEN_REPARSE_POINT | (directory ? FILE_FLAG_BACKUP_SEMANTICS : 0), nullptr);
        if (handle == INVALID_HANDLE_VALUE) lastError(L"Open driver package path");
        const auto attrs = info().dwFileAttributes;
        if ((attrs & FILE_ATTRIBUTE_REPARSE_POINT) || bool(attrs & FILE_ATTRIBUTE_DIRECTORY) != directory)
            fail(L"Driver package path type", ERROR_INVALID_NAME);
    }
};

// Open parent directories in order, retaining the handles while SetupAPI uses the source paths.
struct SourceFiles {
    File directories[MAX_PATH / 2];
    File files[std::size(payload)];

    explicit SourceFiles(const std::wstring &root) {
        if (root.size() < 4 || root[1] != L':' || root[2] != L'\\')
            fail(L"Driver package volume", ERROR_INVALID_NAME);
        size_t index = 0;
        for (size_t pos = root.find(L'\\', 3); pos != std::wstring::npos; pos = root.find(L'\\', pos + 1))
            directories[index++].open(root.substr(0, pos), true);
        for (size_t i = 0; i < std::size(payload); ++i)
            files[i].open(root + payload[i]);
    }
};

void verifyVersion(const wchar_t *path) {
    HINF inf = SetupOpenInfFileW(path, nullptr, INF_STYLE_WIN4, nullptr);
    if (inf == INVALID_HANDLE_VALUE) lastError(L"SetupOpenInfFile");
    struct CloseInf { HINF h; ~CloseInf() { SetupCloseInfFile(h); } } close{inf};
    INFCONTEXT line{};
    wchar_t ver[32]{}, cat[MAX_PATH]{};
    if (!SetupFindFirstLineW(inf, L"Version", L"DriverVer", &line) ||
        !SetupGetStringFieldW(&line, 2, ver, std::size(ver), nullptr) ||
        !SetupFindFirstLineW(inf, L"Version", L"CatalogFile", &line) ||
        !SetupGetStringFieldW(&line, 1, cat, std::size(cat), nullptr)) lastError(L"Read driver version and catalog");
    if (!same(ver, L"100.103.104.30200") || !same(cat, catName))
        fail(L"Driver version and catalog", ERROR_INVALID_DATA);
}

bool sameContents(const File &a, const File &b) {
    LARGE_INTEGER zero{};
    if (!SetFilePointerEx(a.handle, zero, nullptr, FILE_BEGIN)) lastError(L"Seek package source");
    char x[8192], y[8192];
    DWORD nx, ny;
    do {
        if (!ReadFile(a.handle, x, sizeof(x), &nx, nullptr) || !ReadFile(b.handle, y, sizeof(y), &ny, nullptr))
            lastError(L"Read driver package content");
        if (nx != ny || std::memcmp(x, y, nx) != 0) return false;
    } while (nx != 0);
    return true;
}

// The published name resolves the package; file identities bind the record to this staging instance.
struct FileId {
    DWORD volume, indexHigh, indexLow, createdHigh, createdLow;
};

FileId id(const File &file) {
    auto info = file.info();
    if (!(info.nFileIndexHigh | info.nFileIndexLow)) fail(L"Driver Store file identity", ERROR_INVALID_DATA);
    return {info.dwVolumeSerialNumber, info.nFileIndexHigh, info.nFileIndexLow,
            info.ftCreationTime.dwHighDateTime, info.ftCreationTime.dwLowDateTime};
}

struct Package {
    DWORD format = 1;
    DWORD rollback = 0;
    wchar_t published[MAX_PATH]{};
    wchar_t store[MAX_PATH]{};
    FileId files[2]{};
};

const wchar_t *leaf(const wchar_t *path) {
    const auto p = std::wcsrchr(path, L'\\');
    return p ? p + 1 : path;
}

bool oemName(const wchar_t *name) {
    if (std::wcslen(name) < 8 || CompareStringOrdinal(name, 3, L"oem", 3, TRUE) != CSTR_EQUAL) return false;
    name += 3;
    if (*name < L'0' || *name > L'9') return false;
    while (*name >= L'0' && *name <= L'9') ++name;
    return same(name, L".inf");
}

std::wstring publishedPath(const wchar_t *name) {
    wchar_t windows[MAX_PATH]{};
    const auto length = GetSystemWindowsDirectoryW(windows, std::size(windows));
    if (!length) lastError(L"GetSystemWindowsDirectory");
    if (length >= std::size(windows)) fail(L"GetSystemWindowsDirectory", ERROR_INSUFFICIENT_BUFFER);
    return std::wstring(windows) + L"\\INF\\" + name;
}

void storeLocation(const std::wstring &published, wchar_t (&path)[MAX_PATH]) {
    if (!SetupGetInfDriverStoreLocationW(published.c_str(), nullptr, nullptr, path, std::size(path), nullptr))
        lastError(L"SetupGetInfDriverStoreLocation");
}

Package resolve(const wchar_t *published, const SourceFiles *source = nullptr) {
    Package result;
    if (!oemName(published)) fail(L"Published package name", ERROR_INVALID_NAME);
    std::wcscpy(result.published, published);
    auto path = publishedPath(published);
    storeLocation(path, result.store);
    wchar_t mapped[MAX_PATH]{};
    if (!SetupGetInfPublishedNameW(result.store, mapped, std::size(mapped), nullptr))
        lastError(L"SetupGetInfPublishedName");
    if (!same(path.c_str(), mapped) || !same(leaf(result.store), infName))
        fail(L"Driver Store package mapping", ERROR_INVALID_DATA);

    std::wstring root(result.store, leaf(result.store) - result.store);
    const size_t count = source ? std::size(payload) : std::size(result.files);
    for (size_t i = 0; i < count; ++i) {
        File stored;
        stored.open(root + payload[i], false, true);
        if (i < std::size(result.files)) result.files[i] = id(stored);
        if (source && !sameContents(source->files[i], stored))
            fail(L"Driver Store package content", ERROR_INVALID_DATA);
    }
    return result;
}

bool samePackage(const Package &a, const Package &b) {
    return same(a.published, b.published) && same(a.store, b.store) &&
           std::memcmp(a.files, b.files, sizeof(a.files)) == 0;
}

bool current(const Package &package) {
    // Test the published file separately: an error mapping an existing INF is actionable.
    const auto published = publishedPath(package.published);
    if (GetFileAttributesW(published.c_str()) == INVALID_FILE_ATTRIBUTES) {
        auto code = GetLastError();
        if (missing(code)) return false;
        fail(L"Read published package", code);
    }
    wchar_t store[MAX_PATH]{};
    storeLocation(published, store);
    if (!same(store, package.store)) return false;
    return samePackage(resolve(package.published), package);
}

struct State {
    HKEY key = nullptr;
    explicit State(MSIHANDLE msi, bool create = false) {
        auto product = property(msi, L"ProductCode");
        if (product.size() != 38 || product.front() != L'{' || product.back() != L'}' ||
            product.find_first_not_of(L"{}0123456789abcdefABCDEF-") != std::wstring::npos)
            fail(L"MSI product identity", ERROR_INVALID_DATA);
        auto path = L"SOFTWARE\\Venera VirtIO Socket Transport\\" + product;
        constexpr REGSAM access = KEY_QUERY_VALUE | KEY_SET_VALUE | KEY_WOW64_64KEY;
        auto result = create
            ? RegCreateKeyExW(HKEY_LOCAL_MACHINE, path.c_str(), 0, nullptr, REG_OPTION_NON_VOLATILE,
                              access, nullptr, &key, nullptr)
            : RegOpenKeyExW(HKEY_LOCAL_MACHINE, path.c_str(), 0, access, &key);
        if (!create && result == ERROR_FILE_NOT_FOUND) return;
        if (result != ERROR_SUCCESS) fail(L"Open driver ownership key", result);
    }
    ~State() { if (key) RegCloseKey(key); }

    bool read(Package &package) const {
        if (!key) return false;
        DWORD type = 0, size = sizeof(package);
        auto result = RegQueryValueExW(key, valueName, nullptr, &type, reinterpret_cast<BYTE *>(&package), &size);
        if (result == ERROR_FILE_NOT_FOUND) return false;
        if (result != ERROR_SUCCESS) fail(L"Read driver ownership record", result);
        if (type != REG_BINARY || size != sizeof(package) || package.format != 1 || package.rollback > 1 ||
            !std::wmemchr(package.published, L'\0', std::size(package.published)) ||
            !std::wmemchr(package.store, L'\0', std::size(package.store)) || !oemName(package.published))
            fail(L"Driver ownership record", ERROR_INVALID_DATA);
        return true;
    }

    void write(const Package &package) const {
        auto result = RegSetValueExW(key, valueName, 0, REG_BINARY,
                                    reinterpret_cast<const BYTE *>(&package), sizeof(package));
        if (result != ERROR_SUCCESS) fail(L"Write driver ownership record", result);
    }

    void clear() const {
        auto result = RegDeleteValueW(key, valueName);
        if (result != ERROR_SUCCESS && result != ERROR_FILE_NOT_FOUND) fail(L"Clear driver ownership record", result);
    }
};

void reboot(MSIHANDLE msi, BOOL need) {
    if (need) log(msi, L"Restart Windows to complete the driver operation", ERROR_SUCCESS, INSTALLMESSAGE_WARNING);
}

using UninstallDriver = BOOL (WINAPI *)(HWND, LPCWSTR, DWORD, PBOOL);

UninstallDriver uninstallFunction() {
    // Newdev is already loaded for UpdateDriverForPlugAndPlayDevicesW.
    const auto module = GetModuleHandleW(L"newdev.dll");
    if (!module) lastError(L"GetModuleHandle(newdev.dll)");
    const auto address = GetProcAddress(module, "DiUninstallDriverW");
    if (!address) lastError(L"GetProcAddress(DiUninstallDriverW)");
    UninstallDriver function = nullptr;
    static_assert(sizeof(function) == sizeof(address));
    std::memcpy(&function, &address, sizeof(function));
    return function;
}

void uninstall(MSIHANDLE msi, const Package &package) {
    if (!current(package)) return;
    BOOL need = FALSE;
    const BOOL ok = uninstallFunction()(nullptr, package.store, 0, &need);
    const auto code = ok ? ERROR_SUCCESS : GetLastError();
    reboot(msi, need);
    if (!ok) fail(L"DiUninstallDriver", code);
}

void prepare(MSIHANDLE msi) {
    sourceRoot(msi);
    State state(msi);
    Package package;
    if (state.read(package) && package.rollback) {
        package.rollback = 0;
        state.write(package);
    }
}

void install(MSIHANDLE msi) {
    uninstallFunction(); // Confirm the target OS supports removal before staging.
    const auto root = sourceRoot(msi);
    SourceFiles source(root);
    const auto path = root + infName;
    verifyVersion(path.c_str());
    State state(msi, true);
    Package prior;
    const bool owned = state.read(prior) && current(prior);
    if (owned && !samePackage(resolve(prior.published, &source), prior))
        fail(L"Installed driver ownership", ERROR_INVALID_DATA);

    wchar_t published[MAX_PATH]{};
    // NOOVERWRITE makes the preexisting-package test part of the staging operation.
    const BOOL added = SetupCopyOEMInfW(path.c_str(), nullptr, SPOST_PATH, SP_COPY_NOOVERWRITE,
                                       published, std::size(published), nullptr, nullptr);
    if (!added) {
        const DWORD code = GetLastError();
        if (code != ERROR_FILE_EXISTS) fail(L"SetupCopyOEMInf", code);
    }
    const auto name = leaf(published);
    if (!oemName(name) || !same(publishedPath(name).c_str(), published))
        fail(L"SetupCopyOEMInf published path", ERROR_INVALID_DATA);
    Package package;
    try {
        package = resolve(name, &source);
    } catch (...) {
        log(msi, added ? L"Newly staged package requires identity inspection" : L"Existing package requires identity inspection");
        log(msi, published);
        throw;
    }
    if (added) {
        package.rollback = 1;
        try {
            state.write(package);
        } catch (...) {
            try { uninstall(msi, package); }
            catch (const Failure &e) { log(msi, e.step, e.code); }
            catch (...) { log(msi, L"Clean up staged package after ownership write failure", ERROR_GEN_FAILURE); }
            throw;
        }
    }
    log(msi, added ? L"Staged and registered the driver package" : L"Found the staged driver package");

    // These generic IDs are in the shipped INF, after each revision-specific ID.
    for (auto hwid : {L"PCI\\VEN_1AF4&DEV_1012", L"PCI\\VEN_1AF4&DEV_1053"}) {
        BOOL need = FALSE;
        const BOOL ok = UpdateDriverForPlugAndPlayDevicesW(nullptr, hwid, path.c_str(), INSTALLFLAG_NONINTERACTIVE, &need);
        const auto code = ok ? ERROR_SUCCESS : GetLastError();
        reboot(msi, need);
        if (!ok && code != ERROR_NO_SUCH_DEVINST && code != ERROR_NO_MORE_ITEMS)
            fail(L"UpdateDriverForPlugAndPlayDevices", code);
    }
}

void remove(MSIHANDLE msi) {
    sourceRoot(msi);
    State state(msi);
    Package package;
    if (!state.read(package)) return;
    if (MsiGetMode(msi, MSIRUNMODE_ROLLBACK) && !package.rollback) return;
    uninstall(msi, package);
    state.clear();
}

UINT run(MSIHANDLE msi, void (*action)(MSIHANDLE)) noexcept {
    try {
        action(msi);
        return ERROR_SUCCESS;
    } catch (const Failure &e) {
        log(msi, e.step, e.code);
    } catch (const std::bad_alloc &) {
        log(msi, L"Allocate driver operation data", ERROR_OUTOFMEMORY);
    } catch (...) {
        log(msi, L"Unexpected driver operation failure", ERROR_GEN_FAILURE);
    }
    return ERROR_INSTALL_FAILURE;
}

} // namespace

extern "C" __declspec(dllexport) UINT __stdcall PrepareTransport(MSIHANDLE msi) { return run(msi, prepare); }
extern "C" __declspec(dllexport) UINT __stdcall InstallTransport(MSIHANDLE msi) { return run(msi, install); }
extern "C" __declspec(dllexport) UINT __stdcall RemoveTransport(MSIHANDLE msi) { return run(msi, remove); }
