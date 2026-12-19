// SPDX-License-Identifier: MIT
// Keep RemoteApp window shapes and visibility in sync with the local compositor.
#include <windows.h>
#include <dwmapi.h>
#include <tlhelp32.h>
#include <map>

namespace {
constexpr DWORD kStartupGraceMs = 10000;
constexpr DWORD kWindowCornerPreference = 33;
constexpr int kDoNotRound = 1;

HANDLE find_rdpshell(DWORD session_id)
{
    HANDLE snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
    if (snapshot == INVALID_HANDLE_VALUE)
        return nullptr;

    PROCESSENTRY32W entry{};
    entry.dwSize = sizeof(entry);
    HANDLE process = nullptr;
    for (BOOL ok = Process32FirstW(snapshot, &entry); ok; ok = Process32NextW(snapshot, &entry)) {
        if (_wcsicmp(entry.szExeFile, L"rdpshell.exe") != 0)
            continue;
        DWORD process_session = 0;
        if (!ProcessIdToSessionId(entry.th32ProcessID, &process_session) || process_session != session_id)
            continue;
        process = OpenProcess(SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION, FALSE, entry.th32ProcessID);
        if (process)
            break;
    }
    CloseHandle(snapshot);
    return process;
}

DWORD g_session_id;
std::map<HWND, RECT> clips;

bool class_is(HWND window, const wchar_t* name)
{
    wchar_t cls[128];
    return GetClassNameW(window, cls, ARRAYSIZE(cls)) && wcscmp(cls, name) == 0;
}

bool shell_frame(DWORD pid)
{
    HANDLE process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, pid);
    if (!process)
        return false;
    wchar_t path[MAX_PATH];
    DWORD size = ARRAYSIZE(path);
    bool ok = QueryFullProcessImageNameW(process, 0, path, &size);
    CloseHandle(process);
    const wchar_t* name = ok ? wcsrchr(path, L'\\') : nullptr;
    return name && _wcsicmp(name + 1, L"ShellAppRuntime.exe") == 0;
}

// Never overwrite a region owned or subsequently changed by the application.
// SetWindowRgn itself generates a location event, so updates must be idempotent.
void clip_window(HWND window, const RECT* desired)
{
    auto it = clips.find(window);
    if (!desired && it == clips.end())
        return;
    HRGN current = CreateRectRgn(0, 0, 0, 0);
    if (!current)
        return;
    RECT box{};
    int type = GetWindowRgn(window, current);
    GetRgnBox(current, &box);
    DeleteObject(current);
    if (type != ERROR) {
        if (it == clips.end() || type != SIMPLEREGION || !EqualRect(&it->second, &box)) {
            clips.erase(window);
            return;
        }
        if (desired && EqualRect(desired, &box))
            return;
    }
    if (!desired) {
        if (type == ERROR || SetWindowRgn(window, nullptr, TRUE))
            clips.erase(window);
        return;
    }
    HRGN region = CreateRectRgnIndirect(desired);
    if (region && SetWindowRgn(window, region, TRUE))
        clips[window] = *desired;
    else if (region)
        DeleteObject(region);
}

void update_window(HWND window, DWORD event)
{
    if (event == EVENT_OBJECT_DESTROY) {
        clips.erase(window);
        return;
    }
    if (event == EVENT_OBJECT_HIDE || !IsWindowVisible(window)) {
        clip_window(window, nullptr);
        return;
    }
    const LONG style = GetWindowLongW(window, GWL_STYLE);
    if (style & WS_CHILD)
        return;
    const LONG ex = GetWindowLongW(window, GWL_EXSTYLE);
    const bool popup = (style & WS_POPUP) && (ex & WS_EX_NOACTIVATE) && (ex & WS_EX_NOREDIRECTIONBITMAP);
    if (!popup && event != EVENT_OBJECT_SHOW && event != EVENT_OBJECT_CREATE)
        return;
    DWORD pid = 0, session = 0;
    GetWindowThreadProcessId(window, &pid);
    if (!pid || !ProcessIdToSessionId(pid, &session) || session != g_session_id)
        return;
    HWND owner = GetWindow(window, GW_OWNER);
    if (popup) {
        const bool menu = owner && class_is(window, L"Microsoft.UI.Content.PopupWindowSiteBridge") &&
                          class_is(owner, L"Notepad");
        const bool ime = !owner && (ex & WS_EX_TOPMOST) && class_is(window, L"ApplicationFrameWindow") &&
                         !GetWindowTextLengthW(window) && shell_frame(pid);
        if (!menu && !ime)
            return;
        RECT bounds;
        int dpi = GetDpiForWindow(window);
        if (!dpi || !GetWindowRect(window, &bounds))
            return;
        int width = bounds.right - bounds.left, height = bounds.bottom - bounds.top;
        // Only the single-line candidate strip has this aspect ratio and height.
        // Expanded panels and other shell frames have different shadow margins.
        bool strip = width > 3 * height && height >= MulDiv(68, dpi, 96) && height <= MulDiv(78, dpi, 96);
        if (ime && !strip) {
            clip_window(window, nullptr);
            return;
        }
        DWORD cloaked = 0;
        if (FAILED(DwmGetWindowAttribute(window, DWMWA_CLOAKED, &cloaked, sizeof(cloaked))))
            return;
        if (cloaked) {
            // A cloaked popup can be reused on uncloak without another ShowWindow.
            // Release our region, but leave visibility under the owner's control.
            clip_window(window, nullptr);
            return;
        }
        // Shadow insets measured at 144 DPI. Scale down conservatively to avoid clipping content.
        int side = (ime ? 17 : 16) * dpi / 144;
        RECT content{side, (ime ? 29 : 4) * dpi / 144, width - side, height - 28 * dpi / 144};
        clip_window(window, IsRectEmpty(&content) ? nullptr : &content);
        return;
    }
    if (owner || (ex & (WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW)) || (style & WS_CAPTION) != WS_CAPTION)
        return;
    int preference = 0;
    if (SUCCEEDED(DwmGetWindowAttribute(window, kWindowCornerPreference, &preference, sizeof(preference))) &&
        preference != kDoNotRound)
        DwmSetWindowAttribute(window, kWindowCornerPreference, &kDoNotRound, sizeof(kDoNotRound));
}

BOOL CALLBACK enum_window(HWND window, LPARAM)
{
    update_window(window, EVENT_OBJECT_SHOW);
    return TRUE;
}

void CALLBACK session_win_event(HWINEVENTHOOK, DWORD event, HWND window, LONG object, LONG child, DWORD, DWORD)
{
    if (window && object == OBJID_WINDOW && child == CHILDID_SELF)
        update_window(window, event);
}
} // namespace

int WINAPI WinMain(HINSTANCE, HINSTANCE, LPSTR, int)
{
    SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    if (!GetSystemMetrics(SM_REMOTESESSION))
        return 0;
    HANDLE singleton = CreateMutexW(nullptr, TRUE, L"Local\\VeneraRailCorners");
    if (!singleton)
        return 1;
    if (GetLastError() == ERROR_ALREADY_EXISTS) {
        CloseHandle(singleton);
        return 0;
    }
    if (!ProcessIdToSessionId(GetCurrentProcessId(), &g_session_id)) {
        CloseHandle(singleton);
        return 1;
    }

    HANDLE rdpshell = find_rdpshell(g_session_id);
    if (!rdpshell) {
        HANDLE grace = CreateWaitableTimerW(nullptr, TRUE, nullptr);
        if (!grace) {
            CloseHandle(singleton);
            return 1;
        }
        LARGE_INTEGER due{};
        due.QuadPart = -static_cast<LONGLONG>(kStartupGraceMs) * 10000;
        if (!SetWaitableTimer(grace, &due, 0, nullptr, nullptr, FALSE)) {
            CloseHandle(grace);
            CloseHandle(singleton);
            return 1;
        }
        WaitForSingleObject(grace, INFINITE);
        CloseHandle(grace);
        rdpshell = find_rdpshell(g_session_id);
        if (!rdpshell) {
            CloseHandle(singleton);
            return 0;
        }
    }

    auto hook = [](DWORD first, DWORD last) {
        return SetWinEventHook(first, last, nullptr, session_win_event, 0, 0,
                               WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS);
    };
    HWINEVENTHOOK visibility = hook(EVENT_OBJECT_CREATE, EVENT_OBJECT_HIDE);
    HWINEVENTHOOK cloak = hook(EVENT_OBJECT_CLOAKED, EVENT_OBJECT_UNCLOAKED);
    HWINEVENTHOOK location = hook(EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_LOCATIONCHANGE);
    if (!visibility || !cloak || !location) {
        CloseHandle(rdpshell);
        CloseHandle(singleton);
        return 1;
    }
    EnumWindows(enum_window, 0);

    MSG message;
    bool running = true;
    while (running) {
        DWORD result = MsgWaitForMultipleObjectsEx(1, &rdpshell, INFINITE, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
        if (result == WAIT_OBJECT_0)
            running = false;
        else if (result == WAIT_OBJECT_0 + 1) {
            while (PeekMessageW(&message, nullptr, 0, 0, PM_REMOVE)) {
                if (message.message == WM_QUIT) {
                    running = false;
                    break;
                }
                TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        } else {
            running = false;
        }
    }
    UnhookWinEvent(location);
    UnhookWinEvent(cloak);
    UnhookWinEvent(visibility);
    while (!clips.empty()) {
        HWND window = clips.begin()->first;
        clip_window(window, nullptr);
        clips.erase(window);
    }
    CloseHandle(rdpshell);
    ReleaseMutex(singleton);
    CloseHandle(singleton);
    return 0;
}
