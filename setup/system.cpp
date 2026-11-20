// SPDX-License-Identifier: MIT
// Reads the system state the installer decides on: Windows, the VirtIO GPU and its driver, Secure Boot, test signing
// and the other code integrity policies that affect test-signed drivers, and what is installed already.
#include "setup.h"

#include <setupapi.h>
#include <msi.h>
#include <wincrypt.h>
#include <winternl.h>
#include <shellapi.h>

#include <algorithm>
#include <cwctype>
#include <filesystem>
#include <fstream>
#include <iterator>

extern "C" BOOL WINAPI SetupGetInfDriverStoreLocationW(PCWSTR, PSP_ALTPLATFORM_INFO_V2, PCWSTR, PWSTR, DWORD, PDWORD);

namespace {

std::wstring upper(std::wstring s)
{
    std::transform(s.begin(), s.end(), s.begin(), [](wchar_t c) { return std::towupper(c); });
    return s;
}

std::wstring reg_string(HKEY root, const wchar_t* key, const wchar_t* value)
{
    wchar_t buf[512];
    DWORD size = sizeof(buf);
    if (RegGetValueW(root, key, value, RRF_RT_REG_SZ, nullptr, buf, &size) != ERROR_SUCCESS)
        return {};
    return buf;
}

DWORD reg_dword(HKEY root, const wchar_t* key, const wchar_t* value, DWORD fallback)
{
    DWORD v = 0, size = sizeof(v);
    if (RegGetValueW(root, key, value, RRF_RT_REG_DWORD, nullptr, &v, &size) != ERROR_SUCCESS)
        return fallback;
    return v;
}

DWORD os_build()
{
    using RtlGetVersionFn = LONG(WINAPI*)(OSVERSIONINFOW*);
    auto get = reinterpret_cast<RtlGetVersionFn>(GetProcAddress(GetModuleHandleW(L"ntdll.dll"), "RtlGetVersion"));
    OSVERSIONINFOW info = {sizeof(info)};
    if (!get || get(&info) != 0)
        return 0;
    return info.dwBuildNumber;
}

bool native_x64()
{
    USHORT process = 0, native = 0;
    if (!IsWow64Process2(GetCurrentProcess(), &process, &native))
        return false;
    return native == IMAGE_FILE_MACHINE_AMD64;
}

ULONG code_integrity_options()
{
    SYSTEM_CODEINTEGRITY_INFORMATION info = {sizeof(info), 0};
    if (NtQuerySystemInformation(SystemCodeIntegrityInformation, &info, sizeof(info), nullptr) != 0)
        return 0;
    return info.CodeIntegrityOptions;
}

std::vector<std::wstring> multi_sz(const std::vector<BYTE>& buf)
{
    std::vector<std::wstring> out;
    auto p = reinterpret_cast<const wchar_t*>(buf.data());
    auto end = p + buf.size() / sizeof(wchar_t);
    while (p < end && *p) {
        std::wstring s(p);
        p += s.size() + 1;
        out.push_back(std::move(s));
    }
    return out;
}

// The present devices with kHardwareId among their hardware IDs, and the driver of the first.
void find_devices(SystemState& s)
{
    HDEVINFO set = SetupDiGetClassDevsW(nullptr, L"PCI", nullptr, DIGCF_ALLCLASSES | DIGCF_PRESENT);
    if (set == INVALID_HANDLE_VALUE)
        fail(L"Listing the PCI devices failed");
    SP_DEVINFO_DATA dev = {sizeof(dev)};
    for (DWORD i = 0; SetupDiEnumDeviceInfo(set, i, &dev); i++) {
        if (!is_virtio_gpu(set, &dev))
            continue;
        if (s.devices++ > 0)
            continue;
        HKEY key = SetupDiOpenDevRegKey(set, &dev, DICS_FLAG_GLOBAL, 0, DIREG_DRV, KEY_READ);
        if (key == INVALID_HANDLE_VALUE) {
            s.device_driver.clear();  // no driver configured
            continue;
        }
        s.device_driver = reg_string(key, nullptr, L"DriverDesc");
        s.device_provider = reg_string(key, nullptr, L"ProviderName");
        s.device_version = reg_string(key, nullptr, L"DriverVersion");
        s.device_inf = reg_string(key, nullptr, L"InfPath");
        RegCloseKey(key);
    }
    SetupDiDestroyDeviceInfoList(set);
}

std::wstring inf_line(HINF inf, const wchar_t* section, const wchar_t* key)
{
    wchar_t buf[512];
    if (!SetupGetLineTextW(nullptr, inf, section, key, buf, ARRAYSIZE(buf), nullptr))
        return {};
    return buf;
}

// An INF's text, whichever encoding it is in (UTF-16 with a byte order mark, or ANSI).
std::wstring read_inf_text(const std::filesystem::path& path)
{
    std::ifstream f(path, std::ios::binary);
    std::string raw((std::istreambuf_iterator<char>(f)), std::istreambuf_iterator<char>());
    if (raw.size() >= 2 && static_cast<unsigned char>(raw[0]) == 0xFF && static_cast<unsigned char>(raw[1]) == 0xFE)
        return std::wstring(reinterpret_cast<const wchar_t*>(raw.data() + 2), (raw.size() - 2) / sizeof(wchar_t));
    return std::wstring(raw.begin(), raw.end());
}

bool has_cert()
{
    HCERTSTORE store = CertOpenStore(CERT_STORE_PROV_SYSTEM_W, 0, 0,
        CERT_SYSTEM_STORE_LOCAL_MACHINE | CERT_STORE_READONLY_FLAG, L"My");
    if (!store)
        return false;
    PCCERT_CONTEXT cert = CertFindCertificateInStore(store, X509_ASN_ENCODING, 0, CERT_FIND_SUBJECT_STR_W,
        kCertSubject, nullptr);
    if (cert)
        CertFreeCertificateContext(cert);
    CertCloseStore(store, 0);
    return cert != nullptr;
}

Presence viosock_staged()
{
    const auto windows = known_folder(FOLDERID_Windows);
    if (windows.empty())
        return Presence::Unknown;
    std::error_code ec;
    bool uncertain = false;
    const std::filesystem::directory_iterator end;
    for (auto it = std::filesystem::directory_iterator(windows + L"\\INF", ec); !ec && it != end; it.increment(ec)) {
        const auto name = upper(it->path().filename().wstring());
        if (!name.starts_with(L"OEM") || !name.ends_with(L".INF"))
            continue;
        HINF inf = SetupOpenInfFileW(it->path().c_str(), nullptr, INF_STYLE_WIN4, nullptr);
        if (inf == INVALID_HANDLE_VALUE) {
            uncertain = true;
            continue;
        }
        // Match the upstream Windows 11 x64 INF's version, catalog, provider, and Driver Store name.
        INFCONTEXT line{};
        wchar_t date[32]{}, version[32]{};
        const bool candidate = SetupFindFirstLineW(inf, L"Version", L"DriverVer", &line) &&
            SetupGetStringFieldW(&line, 1, date, ARRAYSIZE(date), nullptr) &&
            SetupGetStringFieldW(&line, 2, version, ARRAYSIZE(version), nullptr) &&
            wcscmp(date, L"07/22/2026") == 0 && wcscmp(version, L"100.103.104.30200") == 0 &&
            _wcsicmp(inf_line(inf, L"Version", L"Provider").c_str(), L"Red Hat, Inc.") == 0 &&
            _wcsicmp(inf_line(inf, L"Version", L"CatalogFile").c_str(), L"viosock.cat") == 0;
        SetupCloseInfFile(inf);
        if (candidate) {
            wchar_t stored[MAX_PATH]{};
            if (SetupGetInfDriverStoreLocationW(it->path().c_str(), nullptr, nullptr, stored, ARRAYSIZE(stored), nullptr)) {
                if (_wcsicmp(std::filesystem::path(stored).filename().c_str(), L"viosock.inf") == 0)
                    return Presence::Present;
            } else {
                uncertain = true;
            }
        }
    }
    return ec || uncertain ? Presence::Unknown : Presence::Absent;
}

}  // namespace

bool is_virtio_gpu(HDEVINFO set, SP_DEVINFO_DATA* dev)
{
    std::vector<BYTE> buf(4096);
    DWORD size = 0;
    if (!SetupDiGetDeviceRegistryPropertyW(set, dev, SPDRP_HARDWAREID, nullptr, buf.data(), buf.size() - 4, &size))
        return false;
    buf.resize(size + 4);
    auto ids = multi_sz(buf);
    return std::any_of(ids.begin(), ids.end(), [](const std::wstring& id) { return upper(id) == kHardwareId; });
}

bool DriverPackage::ours() const
{
    return provider == kProvider;
}

std::vector<DriverPackage> gpu_packages()
{
    std::vector<DriverPackage> out;
    std::filesystem::path dir = known_folder(FOLDERID_Windows) + L"\\INF";
    std::error_code ec;
    for (const auto& entry : std::filesystem::directory_iterator(dir, ec)) {
        std::wstring name = entry.path().filename().wstring();
        if (upper(name).rfind(L"OEM", 0) != 0 || upper(entry.path().extension().wstring()) != L".INF")
            continue;
        if (upper(read_inf_text(entry.path())).find(kDeviceIdPrefix) == std::wstring::npos)
            continue;
        HINF inf = SetupOpenInfFileW(entry.path().c_str(), nullptr, INF_STYLE_WIN4, nullptr);
        if (inf == INVALID_HANDLE_VALUE)
            continue;
        DriverPackage p = {name, inf_line(inf, L"Version", L"Provider"), inf_line(inf, L"Version", L"DriverVer"),
                           inf_line(inf, L"Version", L"Class")};
        SetupCloseInfFile(inf);
        if (_wcsicmp(p.cls.c_str(), L"Display") == 0 || _wcsicmp(p.cls.c_str(), L"Extension") == 0)
            out.push_back(std::move(p));
    }
    std::sort(out.begin(), out.end(), [](const DriverPackage& a, const DriverPackage& b) { return a.inf < b.inf; });
    return out;
}

static Presence viosock_msi_registration()
{
    HMODULE msi = LoadLibraryExW(L"msi.dll", nullptr, LOAD_LIBRARY_SEARCH_SYSTEM32);
    if (!msi)
        return Presence::Unknown;
    const auto query = reinterpret_cast<decltype(&MsiQueryProductStateW)>(GetProcAddress(msi, "MsiQueryProductStateW"));
    const auto state = query ? query(kViosockProductCode) : INSTALLSTATE_INVALIDARG;
    FreeLibrary(msi);
    if (state == INSTALLSTATE_DEFAULT)
        return Presence::Present;
    if (state == INSTALLSTATE_UNKNOWN || state == INSTALLSTATE_ADVERTISED || state == INSTALLSTATE_ABSENT)
        return Presence::Absent;
    return Presence::Unknown;
}

SystemState inspect(bool diagnostics)
{
    SystemState s;
    s.build = os_build();
    s.x64 = native_x64();
    find_devices(s);

    FIRMWARE_TYPE firmware = FirmwareTypeUnknown;
    s.uefi = GetFirmwareType(&firmware) && firmware == FirmwareTypeUefi;
    s.secure_boot = s.uefi && reg_dword(HKEY_LOCAL_MACHINE, L"SYSTEM\\CurrentControlSet\\Control\\SecureBoot\\State",
                                        L"UEFISecureBootEnabled", 0) != 0;
    ULONG ci = code_integrity_options();
    s.test_signing = ci & CODEINTEGRITY_OPTION_TESTSIGN;
    s.hvci = ci & CODEINTEGRITY_OPTION_HVCI_KMCI_ENABLED;
    s.smart_app_control = reg_dword(HKEY_LOCAL_MACHINE, L"SYSTEM\\CurrentControlSet\\Control\\CI\\Policy",
                                    L"VerifiedAndReputablePolicyState", 0);
    s.vulkan_runtime = GetFileAttributesW((system_dir() + L"\\vulkan-1.dll").c_str()) != INVALID_FILE_ATTRIBUTES;

    s.installed_version = reg_string(HKEY_LOCAL_MACHINE, kUninstallKey, L"DisplayVersion");
    s.packages = gpu_packages();
    s.cert_exists = has_cert();
    auto& c = s.components;
    c.installed = !s.installed_version.empty();
    c.graphics = std::any_of(s.packages.begin(), s.packages.end(), [](const auto& p) { return p.ours(); });
    c.installed |= c.graphics;
    if (c.graphics && !s.device_inf.empty())
        c.collector_coupled = upper(read_inf_text(std::filesystem::path(known_folder(FOLDERID_Windows)) /
            L"INF" / s.device_inf)).find(L"VENERADEBUGGUEST,") != std::wstring::npos;
    const auto panel = known_folder(FOLDERID_ProgramFiles) + L"\\Venera\\" + kPanelExe;
    c.panel = std::filesystem::is_regular_file(panel) &&
        std::filesystem::is_regular_file(known_folder(FOLDERID_ProgramFiles) + L"\\Venera\\" + kPanelCom) &&
        std::filesystem::is_regular_file(known_folder(FOLDERID_CommonPrograms) + L"\\Venera\\" + kPanelName + L".lnk") &&
        !reg_string(HKEY_CLASSES_ROOT, L"DesktopBackground\\Shell\\Venera\\command", nullptr).empty();
    SC_HANDLE scm = OpenSCManagerW(nullptr, nullptr, SC_MANAGER_CONNECT);
    SC_HANDLE service = scm ? OpenServiceW(scm, L"VeneraDebugGuest", SERVICE_QUERY_CONFIG) : nullptr;
    if (service) {
        std::vector<BYTE> buffer(8192);
        DWORD needed = 0;
        auto config = reinterpret_cast<QUERY_SERVICE_CONFIGW*>(buffer.data());
        if (QueryServiceConfigW(service, config, buffer.size(), &needed)) {
            int count = 0;
            auto args = CommandLineToArgvW(config->lpBinaryPathName, &count);
            if (args && count == 2 && _wcsicmp(args[1], L"service") == 0 &&
                _wcsicmp(std::filesystem::path(args[0]).filename().c_str(), L"venera-debug-guest.exe") == 0) {
                c.collector = std::filesystem::is_regular_file(args[0]);
            }
            LocalFree(args);
        }
        CloseServiceHandle(service);
    }
    if (scm)
        CloseServiceHandle(scm);
    c.transport_ready = viosock_ready(diagnostics);
    c.transport_available = viosock_available();
    s.transport_msi = viosock_msi_registration();
    DWORD flags = reg_dword(HKEY_LOCAL_MACHINE, kUninstallKey, L"SelectedComponents", MAXDWORD);
    c.selection_recorded = flags != MAXDWORD;
    if (c.selection_recorded)
        c.requested = {true, (flags & 2) != 0, (flags & 4) != 0, (flags & 8) != 0};
    return s;
}

void write_inspection(const std::wstring& path)
{
    const auto state = inspect(false);
    auto transport_installed = state.transport_msi;
    if (state.transport_msi != Presence::Present) {
        const auto staged = viosock_staged();
        if (staged == Presence::Present || state.transport_msi == Presence::Absent)
            transport_installed = staged;
    }
    const auto& c = state.components;
    const auto selection = components::current_selection(c);
    const unsigned flags = (selection.graphics ? 1 : 0) | (selection.panel ? 2 : 0) |
        (selection.collector ? 4 : 0) | (selection.transport ? 8 : 0);
    auto version = state.installed_version;
    for (auto& ch : version)
        if (ch == L'\r' || ch == L'\n')
            ch = L' ';
    const wchar_t* transport = transport_installed == Presence::Present ? L"1" :
        transport_installed == Presence::Absent ? L"0" : L"unknown";
    const auto text = format(L"\ufeff[Venera]\r\nInstalled=%u\r\nInstalledVersion=%ls\r\nSelection=%u\r\n"
        L"TransportReady=%u\r\nTransportAvailable=%u\r\nTransportInstalled=%ls\r\nTestSigning=%u\r\n",
        static_cast<unsigned>(c.installed), version.c_str(), flags, static_cast<unsigned>(c.transport_ready),
        static_cast<unsigned>(c.transport_available), transport, static_cast<unsigned>(state.test_signing));
    HANDLE file = CreateFileW(path.c_str(), GENERIC_WRITE, 0, nullptr, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, nullptr);
    if (file == INVALID_HANDLE_VALUE)
        fail(L"Opening the Venera status file failed");
    DWORD size = static_cast<DWORD>(text.size() * sizeof(wchar_t)), written = 0;
    const BOOL ok = WriteFile(file, text.data(), size, &written, nullptr);
    const DWORD error = ok ? ERROR_WRITE_FAULT : GetLastError();
    CloseHandle(file);
    if (!ok || written != size)
        fail(L"Writing the Venera status file failed", error);
}

std::wstring SystemState::summary() const
{
    std::wstring out = format(L"Windows build %lu, %ls\n", build, x64 ? L"x64" : L"not x64");
    out += format(L"VirtIO GPU: %d present\n", devices);
    if (devices)
        out += device_driver.empty() ? std::wstring(L"  driver: none configured\n")
                                     : format(L"  driver: %ls (%ls, %ls, %ls)\n", device_driver.c_str(),
                                              device_provider.c_str(), device_version.c_str(), device_inf.c_str());
    out += format(L"Firmware: %ls, Secure Boot %ls\n", uefi ? L"UEFI" : L"BIOS", secure_boot ? L"on" : L"off");
    out += format(L"Test signing: %ls\n", test_signing ? L"on" : L"off");
    out += format(L"Memory integrity (HVCI): %ls\n", hvci ? L"on" : L"off");
    static const wchar_t* sac[] = {L"off", L"on", L"evaluation"};
    out += format(L"Smart App Control: %ls\n", smart_app_control < 3 ? sac[smart_app_control] : L"unknown");
    out += format(L"Vulkan Runtime (vulkan-1.dll): %ls\n", vulkan_runtime ? L"installed" : L"missing");
    out += format(L"Installed: %ls\n", installed_version.empty() ? L"no" : installed_version.c_str());
    for (const auto& p : packages)
        out += format(L"Driver store: %ls  %ls, %ls, %ls\n", p.inf.c_str(), p.provider.c_str(), p.cls.c_str(),
                      p.version.c_str());
    out += format(L"Signing certificate: %ls", cert_exists ? L"exists" : L"not created yet");
    return out;
}
