// SPDX-License-Identifier: MIT
// Replays the same desktop interactions on every build, so UI smoothness can be compared between builds instead of
// judged by feel. Each scenario runs for a fixed time; for each one it writes its start and end (the TSC, the clock
// venera-trace timestamps with, so a trace taken meanwhile can be cut into scenarios), the frames DWM composed, and
// the CPU time used by DWM and by the whole system.
//   uibench [--out FILE] [--d3d11-seconds N] [scenario...]
// Scenarios (all of them, in this order, by default):
//   idle    nothing for 5 s: what DWM costs on a still desktop
//   cursor  the cursor circles at 500 Hz for 10 s, through SendInput like a real mouse
//   drag    a window moves back and forth for 10 s
//   anim    a window is minimized and restored, then windows are opened and closed, 5 times each
//   start   the Start menu is opened and closed 3 times
//   d3d11  explicit only: time hardware Present(1) on a changing window, including over RemoteApp
// Run it in the interactive user's session (input and DWM animations need the user's desktop).
#include <windows.h>
#include <dwmapi.h>
#include <d3d11.h>
#include <wrl/client.h>
#include <algorithm>
#include <intrin.h>
#include <tlhelp32.h>

#include <cmath>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <string>
#include <vector>

namespace {

FILE* out = stdout;
const wchar_t kClass[] = L"venera-uibench";

uint64_t now_filetime()
{
    FILETIME ft;
    GetSystemTimePreciseAsFileTime(&ft);
    return (static_cast<uint64_t>(ft.dwHighDateTime) << 32) | ft.dwLowDateTime;
}

uint64_t to_u64(FILETIME ft) { return (static_cast<uint64_t>(ft.dwHighDateTime) << 32) | ft.dwLowDateTime; }

double seconds_since(LARGE_INTEGER start)
{
    LARGE_INTEGER now, freq;
    QueryPerformanceCounter(&now);
    QueryPerformanceFrequency(&freq);
    return static_cast<double>(now.QuadPart - start.QuadPart) / freq.QuadPart;
}

// Handles messages for up to ms milliseconds, so our windows paint and animate while a scenario waits.
void pump_for(DWORD ms)
{
    DWORD end = GetTickCount() + ms;
    for (;;) {
        MSG msg;
        while (PeekMessageW(&msg, nullptr, 0, 0, PM_REMOVE)) {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        DWORD t = GetTickCount();
        if (static_cast<int32_t>(end - t) <= 0)
            return;
        MsgWaitForMultipleObjects(0, nullptr, FALSE, end - t, QS_ALLINPUT);
    }
}

LRESULT CALLBACK wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp)
{
    if (msg == WM_PAINT) {
        PAINTSTRUCT ps;
        HDC dc = BeginPaint(hwnd, &ps);
        RECT rc;
        GetClientRect(hwnd, &rc);
        HBRUSH brush = CreateSolidBrush(RGB(40, 90, 160));
        FillRect(dc, &rc, brush);
        DeleteObject(brush);
        SetBkMode(dc, TRANSPARENT);
        SetTextColor(dc, RGB(255, 255, 255));
        DrawTextW(dc, L"Venera uibench", -1, &rc, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
        EndPaint(hwnd, &ps);
        return 0;
    }
    return DefWindowProcW(hwnd, msg, wp, lp);
}

HWND make_window(int x, int y)
{
    HWND hwnd = CreateWindowExW(0, kClass, L"Venera uibench", WS_OVERLAPPEDWINDOW, x, y, 800, 500, nullptr, nullptr,
                                GetModuleHandleW(nullptr), nullptr);
    ShowWindow(hwnd, SW_SHOWNORMAL);
    SetForegroundWindow(hwnd);
    UpdateWindow(hwnd);
    return hwnd;
}

DWORD dwm_pid()
{
    DWORD session;
    if (!ProcessIdToSessionId(GetCurrentProcessId(), &session))
        return 0;
    HANDLE snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
    PROCESSENTRY32W pe = {sizeof(pe)};
    DWORD pid = 0;
    for (BOOL ok = Process32FirstW(snap, &pe); ok; ok = Process32NextW(snap, &pe)) {
        DWORD candidate;
        if (_wcsicmp(pe.szExeFile, L"dwm.exe") == 0 && ProcessIdToSessionId(pe.th32ProcessID, &candidate) &&
            candidate == session) {
            pid = pe.th32ProcessID;
            break;
        }
    }
    CloseHandle(snap);
    return pid;
}

// What a scenario is measured by, taken before and after it.
struct Sample {
    uint64_t time, tsc;
    uint64_t frames, refreshes;
    uint64_t sys_idle, sys_kernel, sys_user;  // kernel includes idle
    uint64_t dwm_cpu;                         // 0 when DWM's times cannot be read
};

HANDLE dwm = nullptr;

Sample sample()
{
    Sample s = {};
    s.time = now_filetime();
    s.tsc = __rdtsc();
    DWM_TIMING_INFO info = {};
    info.cbSize = sizeof(info);
    if (SUCCEEDED(DwmGetCompositionTimingInfo(nullptr, &info))) {
        s.frames = info.cFrame;
        s.refreshes = info.cRefresh;
    }
    FILETIME idle, kernel, user;
    GetSystemTimes(&idle, &kernel, &user);
    s.sys_idle = to_u64(idle);
    s.sys_kernel = to_u64(kernel);
    s.sys_user = to_u64(user);
    FILETIME created, exited;
    if (dwm && GetProcessTimes(dwm, &created, &exited, &kernel, &user))
        s.dwm_cpu = to_u64(kernel) + to_u64(user);
    return s;
}

void report(const char* name, const Sample& a, const Sample& b)
{
    double secs = (b.time - a.time) / 1e7;
    uint64_t busy = (b.sys_kernel - a.sys_kernel) + (b.sys_user - a.sys_user) - (b.sys_idle - a.sys_idle);
    uint64_t total = (b.sys_kernel - a.sys_kernel) + (b.sys_user - a.sys_user);
    std::fprintf(out,
                 "scenario %s start=%llu end=%llu secs=%.2f dwm_frames=%llu dwm_fps=%.1f refreshes=%llu "
                 "dwm_cpu_ms=%.0f sys_busy_pct=%.1f\n",
                 name, static_cast<unsigned long long>(a.tsc), static_cast<unsigned long long>(b.tsc), secs,
                 static_cast<unsigned long long>(b.frames - a.frames), (b.frames - a.frames) / secs,
                 static_cast<unsigned long long>(b.refreshes - a.refreshes),
                 dwm ? (b.dwm_cpu - a.dwm_cpu) / 1e4 : -1.0, total ? 100.0 * busy / total : 0.0);
    std::fflush(out);
}

void send_key(WORD vk, bool up)
{
    INPUT in = {};
    in.type = INPUT_KEYBOARD;
    in.ki.wVk = vk;
    in.ki.dwFlags = up ? KEYEVENTF_KEYUP : 0;
    SendInput(1, &in, sizeof(in));
}

void move_cursor(int x, int y)
{
    INPUT in = {};
    in.type = INPUT_MOUSE;
    in.mi.dx = MulDiv(x, 65535, GetSystemMetrics(SM_CXSCREEN) - 1);
    in.mi.dy = MulDiv(y, 65535, GetSystemMetrics(SM_CYSCREEN) - 1);
    in.mi.dwFlags = MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE;
    SendInput(1, &in, sizeof(in));
}

void idle() { pump_for(5000); }

void cursor()
{
    POINT saved;
    GetCursorPos(&saved);
    int cx = GetSystemMetrics(SM_CXSCREEN) / 2, cy = GetSystemMetrics(SM_CYSCREEN) / 2;
    int r = GetSystemMetrics(SM_CYSCREEN) / 4;
    LARGE_INTEGER start;
    QueryPerformanceCounter(&start);
    for (double t; (t = seconds_since(start)) < 10.0;) {
        move_cursor(cx + static_cast<int>(r * std::cos(t * 4)), cy + static_cast<int>(r * std::sin(t * 4)));
        pump_for(2);
    }
    SetCursorPos(saved.x, saved.y);
}

void drag()
{
    HWND hwnd = make_window(100, 200);
    pump_for(500);
    LARGE_INTEGER start;
    QueryPerformanceCounter(&start);
    for (double t; (t = seconds_since(start)) < 10.0;) {
        int x = 100 + static_cast<int>(400 * (1 + std::sin(t * 2)));
        SetWindowPos(hwnd, nullptr, x, 200, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
        pump_for(4);
    }
    DestroyWindow(hwnd);
}

void anim()
{
    HWND hwnd = make_window(300, 200);
    pump_for(500);
    for (int i = 0; i < 5; i++) {
        ShowWindow(hwnd, SW_MINIMIZE);
        pump_for(600);
        ShowWindow(hwnd, SW_RESTORE);
        SetForegroundWindow(hwnd);
        pump_for(600);
    }
    DestroyWindow(hwnd);
    for (int i = 0; i < 5; i++) {
        HWND w = make_window(300 + 20 * i, 200);
        pump_for(600);
        DestroyWindow(w);
        pump_for(600);
    }
}

void start_menu()
{
    for (int i = 0; i < 3; i++) {
        send_key(VK_LWIN, false);
        send_key(VK_LWIN, true);
        pump_for(1500);
        send_key(VK_ESCAPE, false);
        send_key(VK_ESCAPE, true);
        pump_for(1000);
    }
}

// Present times are measured at the application. Compare with RemoteFX Graphics output on the server.
bool failed = false;
unsigned d3d11_seconds = 14;  // Includes 2s of warm-up.

HRESULT measure_present(HWND hwnd)
{
    using Microsoft::WRL::ComPtr;
    DXGI_SWAP_CHAIN_DESC desc{};
    desc.BufferDesc.Format = DXGI_FORMAT_B8G8R8A8_UNORM;
    desc.SampleDesc.Count = 1;
    desc.BufferUsage = DXGI_USAGE_RENDER_TARGET_OUTPUT;
    desc.BufferCount = 2;
    desc.OutputWindow = hwnd;
    desc.Windowed = TRUE;
    desc.SwapEffect = DXGI_SWAP_EFFECT_FLIP_DISCARD;
    ComPtr<ID3D11Device> device;
    ComPtr<ID3D11DeviceContext> context;
    ComPtr<IDXGISwapChain> chain;
    LARGE_INTEGER create_start;
    std::fprintf(out, "d3d11_create_start=%llu\n", static_cast<unsigned long long>(__rdtsc()));
    std::fflush(out);
    QueryPerformanceCounter(&create_start);
    HRESULT hr = D3D11CreateDeviceAndSwapChain(nullptr, D3D_DRIVER_TYPE_HARDWARE, nullptr, 0, nullptr, 0,
                                               D3D11_SDK_VERSION, &desc, &chain, &device, nullptr, &context);
    std::fprintf(out, "device_swapchain_ms=%.2f hr=0x%08lx\n", seconds_since(create_start) * 1000,
                 static_cast<unsigned long>(hr));
    std::fflush(out);
    if (FAILED(hr))
        return hr;
    ComPtr<ID3D11Texture2D> buffer;
    hr = chain->GetBuffer(0, IID_PPV_ARGS(&buffer));
    if (FAILED(hr))
        return hr;
    ComPtr<ID3D11RenderTargetView> target;
    hr = device->CreateRenderTargetView(buffer.Get(), nullptr, &target);
    if (FAILED(hr))
        return hr;
    std::fprintf(out, "dpi=%u venera=%d venus=%d\n", GetDpiForWindow(hwnd),
                 !!GetModuleHandleW(L"venera_d3d11.dll"), !!GetModuleHandleW(L"venera_vulkan_virtio.dll"));
    std::vector<double> intervals;
    LARGE_INTEGER start;
    QueryPerformanceCounter(&start);
    double last = 0;
    unsigned frame = 0;
    while (last < d3d11_seconds) {
        pump_for(0);
        if (!IsWindow(hwnd))
            return E_ABORT;
        // Offset two ramps by a quarter cycle: a skipped frame at a turning point
        // must not make distinct presents look identical to the RAIL pixel probe.
        const auto ramp = [](unsigned phase) {
            phase %= 64;
            return 0.12f + 0.023f * (phase < 32 ? phase : 64 - phase);
        };
        const float color[] = {ramp(frame + 16), ramp(frame), 0.7f, 1.0f};
        ++frame;
        context->ClearRenderTargetView(target.Get(), color);
        hr = chain->Present(1, 0);
        if (hr != S_OK)
            return hr;
        double t = seconds_since(start);
        if (frame == 1) {
            std::fprintf(out, "first_present_ms=%.2f first_present_tsc=%llu\n", seconds_since(create_start) * 1000,
                         static_cast<unsigned long long>(__rdtsc()));
            std::fflush(out);
        }
        if (last >= 2.0) // exclude warm-up
            intervals.push_back((t - last) * 1000);
        last = t;
    }
    if (intervals.empty())
        return E_FAIL;
    double total = 0;
    for (double ms : intervals)
        total += ms;
    // Count the slowest full second too: an average hides bursts of dropped frames.
    size_t slowest = intervals.size(), count = 0;
    double elapsed = 0;
    for (double ms : intervals) {
        elapsed += ms;
        while (elapsed >= 1000) {
            slowest = (std::min)(slowest, count);
            count = 0;
            elapsed -= 1000;
        }
        ++count;
    }
    std::sort(intervals.begin(), intervals.end());
    const size_t n = intervals.size();
    // Same definition as rail-fps.py: reciprocal of the mean duration of the slowest 1% of frames.
    const size_t tail = (n + 99) / 100;
    double tail_ms = 0;
    for (size_t i = n - tail; i < n; ++i)
        tail_ms += intervals[i];
    std::fprintf(out, "present_fps=%.2f p50_ms=%.2f p95_ms=%.2f p99_ms=%.2f max_ms=%.2f min_1s_fps=%zu "
                      "present_low_1pct_fps=%.2f\n",
                 n * 1000 / total, intervals[n / 2], intervals[n * 95 / 100], intervals[n * 99 / 100], intervals.back(),
                 slowest, tail * 1000 / tail_ms);
    return S_OK;
}

void d3d11()
{
    HWND hwnd = make_window(100, 100);
    HRESULT hr = measure_present(hwnd);
    if (hr != S_OK) {
        std::fprintf(out, "d3d11 failed: 0x%08lx\n", static_cast<unsigned long>(hr));
        failed = true;
    }
    DestroyWindow(hwnd);
}

struct Scenario {
    const char* name;
    void (*run)();
};

const Scenario scenarios[] = {
    {"d3d11", d3d11}, {"idle", idle}, {"cursor", cursor}, {"drag", drag}, {"anim", anim}, {"start", start_menu},
};

}  // namespace

int main(int argc, char** argv)
{
    const char* output_path = nullptr;
#ifdef VENERA_RAILBENCH_ONLY
    output_path = "C:\\venera\\live-rail.txt";
#endif
    std::vector<const Scenario*> chosen;
    for (int i = 1; i < argc; i++) {
        if (!std::strcmp(argv[i], "--out") && i + 1 < argc) {
            output_path = argv[++i];
            continue;
        }
        if (!std::strcmp(argv[i], "--d3d11-seconds") && i + 1 < argc) {
            char* end = nullptr;
            const long seconds = std::strtol(argv[++i], &end, 10);
            if (*end || seconds < 3 || seconds > 600) {
                std::fprintf(stderr, "--d3d11-seconds must be an integer from 3 to 600\n");
                return 2;
            }
            d3d11_seconds = static_cast<unsigned>(seconds);
            continue;
        }
        const Scenario* found = nullptr;
        for (const Scenario& s : scenarios)
            if (!std::strcmp(argv[i], s.name))
                found = &s;
        if (!found) {
            std::fprintf(stderr, "unknown scenario %s\n", argv[i]);
            return 2;
        }
#ifdef VENERA_RAILBENCH_ONLY
        if (found->run != d3d11 || !chosen.empty()) {
            std::fprintf(stderr, "railbench runs only a single d3d11 scenario\n");
            return 2;
        }
#endif
        chosen.push_back(found);
    }
    if (chosen.empty()) {
        for (const Scenario& s : scenarios) {
#ifdef VENERA_RAILBENCH_ONLY
            if (s.run == d3d11)
#else
            if (s.run != d3d11)
#endif
                chosen.push_back(&s);
        }
    }

    if (output_path) {
        out = std::fopen(output_path, "w");
        if (!out) {
            std::fprintf(stderr, "cannot open %s\n", output_path);
            return 3;
        }
    }
    SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    timeBeginPeriod(1);
    WNDCLASSW wc = {};
    wc.lpfnWndProc = wndproc;
    wc.hInstance = GetModuleHandleW(nullptr);
    wc.hCursor = LoadCursorA(nullptr, IDC_ARROW);
    wc.lpszClassName = kClass;
    RegisterClassW(&wc);

    if (DWORD pid = dwm_pid())
        dwm = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, pid);
    DWM_TIMING_INFO info = {};
    info.cbSize = sizeof(info);
    HRESULT hr = DwmGetCompositionTimingInfo(nullptr, &info);
    std::fprintf(out, "uibench screen=%dx%d dwm_cpu_access=%s timing=0x%08lx refresh_period_qpc=%llu\n",
                 GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN), dwm ? "yes" : "no",
                 static_cast<unsigned long>(hr), static_cast<unsigned long long>(info.qpcRefreshPeriod));

    for (const Scenario* s : chosen) {
        pump_for(1000);  // let the previous scenario's frames settle
        Sample a = sample();
        s->run();
        Sample b = sample();
        report(s->name, a, b);
    }
    timeEndPeriod(1);
    if (out != stdout) {
        const bool write_error = std::ferror(out) != 0;
        if (std::fclose(out) || write_error) {
            std::fprintf(stderr, "cannot write %s\n", output_path);
            return 3;
        }
    }
    return failed ? 1 : 0;
}
