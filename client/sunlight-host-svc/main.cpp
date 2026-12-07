/**
 * @file main.cpp
 * @brief Elevated Windows SYSTEM service wrapper (SunlightHostService) for Sunlight's
 *        embedded Sunshine streaming engine. Launches Sunshine into the active console
 *        session with LocalSystem privileges for UAC prompts, lock screen, and elevated
 *        games while leaving any upstream SunshineService untouched.
 */

#include <Windows.h>
#include <WtsApi32.h>
#include <shellapi.h>
#include <array>
#include <cstdio>
#include <cstdlib>
#include <filesystem>
#include <string>
#include <vector>

#ifndef PROC_THREAD_ATTRIBUTE_JOB_LIST
#define PROC_THREAD_ATTRIBUTE_JOB_LIST ProcThreadAttributeValue(13, FALSE, TRUE, FALSE)
#endif

namespace {

constexpr wchar_t kServiceName[] = L"SunlightHostService";
constexpr wchar_t kServiceDisplayName[] = L"Sunlight Host Service";
constexpr wchar_t kServiceDescription[] =
    L"Runs Sunlight's embedded Sunshine streaming host in the active console session "
    L"with SYSTEM privileges for UAC, lock-screen, and elevated game capture.";

SERVICE_STATUS_HANDLE g_StatusHandle = nullptr;
SERVICE_STATUS g_Status = {};
HANDLE g_StopEvent = nullptr;
HANDLE g_SessionChangeEvent = nullptr;

std::wstring g_HostBinary;
std::wstring g_HostConfig;
std::wstring g_LogPath;

std::wstring quoteArg(const std::wstring& s)
{
    std::wstring out = L"\"";
    for (wchar_t ch : s) {
        if (ch == L'"') {
            out += L"\\\"";
        } else {
            out.push_back(ch);
        }
    }
    out.push_back(L'"');
    return out;
}

std::wstring selfExecutablePath()
{
    std::array<wchar_t, MAX_PATH> buf{};
    DWORD n = GetModuleFileNameW(nullptr, buf.data(), static_cast<DWORD>(buf.size()));
    return std::wstring(buf.data(), n);
}

void printHelp()
{
    std::printf(
        "Sunlight Host Service (SunlightHostService)\n"
        "Usage:\n"
        "  sunlight-host-svc.exe --install --binary <sunshine.exe> --config <sunshine.conf> [--log <svc.log>] [--auto-start] [--start]\n"
        "  sunlight-host-svc.exe --uninstall\n"
        "  sunlight-host-svc.exe --start | --stop | --restart | --status\n"
        "  sunlight-host-svc.exe --run --binary <sunshine.exe> --config <sunshine.conf> [--log <svc.log>]\n"
        "  sunlight-host-svc.exe --terminate <pid>\n");
}

int doGracefulTermination(DWORD pid)
{
    if (!AttachConsole(pid)) {
        return static_cast<int>(GetLastError());
    }
    SetConsoleCtrlHandler(nullptr, TRUE);
    if (!GenerateConsoleCtrlEvent(CTRL_C_EVENT, 0)) {
        return static_cast<int>(GetLastError());
    }
    return 0;
}

DWORD WINAPI serviceHandlerEx(DWORD dwControl, DWORD dwEventType, LPVOID, LPVOID)
{
    switch (dwControl) {
    case SERVICE_CONTROL_INTERROGATE:
        return NO_ERROR;
    case SERVICE_CONTROL_SESSIONCHANGE:
        if (dwEventType == WTS_CONSOLE_CONNECT && g_SessionChangeEvent) {
            SetEvent(g_SessionChangeEvent);
        }
        return NO_ERROR;
    case SERVICE_CONTROL_PRESHUTDOWN:
    case SERVICE_CONTROL_STOP:
        g_Status.dwCurrentState = SERVICE_STOP_PENDING;
        g_Status.dwControlsAccepted = 0;
        g_Status.dwWaitHint = 20000;
        SetServiceStatus(g_StatusHandle, &g_Status);
        if (g_StopEvent) {
            SetEvent(g_StopEvent);
        }
        return NO_ERROR;
    default:
        return ERROR_CALL_NOT_IMPLEMENTED;
    }
}

HANDLE createJobObjectForChild()
{
    HANDLE job = CreateJobObjectW(nullptr, nullptr);
    if (!job) {
        return nullptr;
    }
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION info{};
    info.BasicLimitInformation.LimitFlags =
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_BREAKAWAY_OK;
    if (!SetInformationJobObject(job, JobObjectExtendedLimitInformation, &info, sizeof(info))) {
        CloseHandle(job);
        return nullptr;
    }
    return job;
}

HANDLE duplicateTokenForSession(DWORD sessionId)
{
    HANDLE currentToken = nullptr;
    if (!OpenProcessToken(GetCurrentProcess(), TOKEN_DUPLICATE, &currentToken)) {
        return nullptr;
    }
    HANDLE newToken = nullptr;
    if (!DuplicateTokenEx(currentToken,
                          TOKEN_ALL_ACCESS,
                          nullptr,
                          SecurityImpersonation,
                          TokenPrimary,
                          &newToken)) {
        CloseHandle(currentToken);
        return nullptr;
    }
    CloseHandle(currentToken);

    if (!SetTokenInformation(newToken, TokenSessionId, &sessionId, sizeof(sessionId))) {
        CloseHandle(newToken);
        return nullptr;
    }
    return newToken;
}

LPPROC_THREAD_ATTRIBUTE_LIST allocateAttrList(DWORD count)
{
    SIZE_T size = 0;
    InitializeProcThreadAttributeList(nullptr, count, 0, &size);
    auto* list = static_cast<LPPROC_THREAD_ATTRIBUTE_LIST>(HeapAlloc(GetProcessHeap(), 0, size));
    if (!list) {
        return nullptr;
    }
    if (!InitializeProcThreadAttributeList(list, count, 0, &size)) {
        HeapFree(GetProcessHeap(), 0, list);
        return nullptr;
    }
    return list;
}

HANDLE openLogFileHandle()
{
    std::wstring path = g_LogPath;
    if (path.empty()) {
        std::array<wchar_t, MAX_PATH> tmp{};
        GetTempPathW(static_cast<DWORD>(tmp.size()), tmp.data());
        path = std::wstring(tmp.data()) + L"sunlight-host-svc.log";
    }
    std::error_code ec;
    std::filesystem::path fsPath(path);
    if (fsPath.has_parent_path()) {
        std::filesystem::create_directories(fsPath.parent_path(), ec);
    }

    SECURITY_ATTRIBUTES sa{sizeof(sa), nullptr, TRUE};
    return CreateFileW(path.c_str(),
                       GENERIC_WRITE,
                       FILE_SHARE_READ | FILE_SHARE_WRITE,
                       &sa,
                       CREATE_ALWAYS,
                       FILE_ATTRIBUTE_NORMAL,
                       nullptr);
}

bool runTerminationHelper(HANDLE consoleToken, DWORD pid)
{
    const std::wstring selfPath = selfExecutablePath();
    std::wstring cmd = quoteArg(selfPath) + L" --terminate " + std::to_wstring(pid);
    STARTUPINFOW si{};
    si.cb = sizeof(si);
    si.lpDesktop = const_cast<LPWSTR>(L"winsta0\\default");

    PROCESS_INFORMATION pi{};
    if (!CreateProcessAsUserW(consoleToken,
                              selfPath.c_str(),
                              cmd.data(),
                              nullptr,
                              nullptr,
                              FALSE,
                              CREATE_UNICODE_ENVIRONMENT | DETACHED_PROCESS,
                              nullptr,
                              nullptr,
                              &si,
                              &pi)) {
        return false;
    }
    WaitForSingleObject(pi.hProcess, 8000);
    DWORD code = 1;
    GetExitCodeProcess(pi.hProcess, &code);
    CloseHandle(pi.hProcess);
    CloseHandle(pi.hThread);
    return code == 0;
}

void terminateSunshine(HANDLE consoleToken, const PROCESS_INFORMATION& pi)
{
    if (!runTerminationHelper(consoleToken, pi.dwProcessId) ||
        WaitForSingleObject(pi.hProcess, 15000) != WAIT_OBJECT_0) {
        TerminateProcess(pi.hProcess, ERROR_PROCESS_ABORTED);
        WaitForSingleObject(pi.hProcess, 5000);
    }
}

VOID WINAPI serviceMain(DWORD, LPWSTR*)
{
    g_StatusHandle = RegisterServiceCtrlHandlerExW(kServiceName, serviceHandlerEx, nullptr);
    if (!g_StatusHandle) {
        ExitProcess(GetLastError());
        return;
    }

    g_Status.dwServiceType = SERVICE_WIN32_OWN_PROCESS;
    g_Status.dwCurrentState = SERVICE_START_PENDING;
    g_Status.dwWin32ExitCode = NO_ERROR;
    SetServiceStatus(g_StatusHandle, &g_Status);

    g_StopEvent = CreateEventW(nullptr, TRUE, FALSE, nullptr);
    g_SessionChangeEvent = CreateEventW(nullptr, FALSE, FALSE, nullptr);
    HANDLE logHandle = openLogFileHandle();
    if (!g_StopEvent || !g_SessionChangeEvent) {
        g_Status.dwWin32ExitCode = GetLastError();
        g_Status.dwCurrentState = SERVICE_STOPPED;
        SetServiceStatus(g_StatusHandle, &g_Status);
        return;
    }

    STARTUPINFOEXW si{};
    si.StartupInfo.cb = sizeof(si);
    si.StartupInfo.lpDesktop = const_cast<LPWSTR>(L"winsta0\\default");
    if (logHandle != INVALID_HANDLE_VALUE) {
        si.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        si.StartupInfo.hStdInput = nullptr;
        si.StartupInfo.hStdOutput = logHandle;
        si.StartupInfo.hStdError = logHandle;
        si.lpAttributeList = allocateAttrList(2);
        if (si.lpAttributeList) {
            UpdateProcThreadAttribute(si.lpAttributeList,
                                    0,
                                    PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
                                    &logHandle,
                                    sizeof(logHandle),
                                    nullptr,
                                    nullptr);
        }
    } else {
        si.lpAttributeList = allocateAttrList(1);
    }

    if (!si.lpAttributeList) {
        g_Status.dwWin32ExitCode = GetLastError();
        g_Status.dwCurrentState = SERVICE_STOPPED;
        SetServiceStatus(g_StatusHandle, &g_Status);
        return;
    }

    g_Status.dwControlsAccepted =
        SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_PRESHUTDOWN | SERVICE_ACCEPT_SESSIONCHANGE;
    g_Status.dwCurrentState = SERVICE_RUNNING;
    SetServiceStatus(g_StatusHandle, &g_Status);

    std::wstring workDir = std::filesystem::path(g_HostBinary).parent_path().wstring();

    while (WaitForSingleObject(g_StopEvent, 2000) != WAIT_OBJECT_0) {
        const DWORD sessionId = WTSGetActiveConsoleSessionId();
        if (sessionId == 0xFFFFFFFF) {
            continue;
        }
        HANDLE consoleToken = duplicateTokenForSession(sessionId);
        if (!consoleToken) {
            continue;
        }
        HANDLE jobHandle = createJobObjectForChild();
        if (!jobHandle) {
            CloseHandle(consoleToken);
            continue;
        }

        UpdateProcThreadAttribute(si.lpAttributeList,
                                0,
                                PROC_THREAD_ATTRIBUTE_JOB_LIST,
                                &jobHandle,
                                sizeof(jobHandle),
                                nullptr,
                                nullptr);

        std::wstring cmdLine = quoteArg(g_HostBinary);
        if (!g_HostConfig.empty()) {
            cmdLine += L" ";
            cmdLine += quoteArg(g_HostConfig);
        }

        PROCESS_INFORMATION pi{};
        if (!CreateProcessAsUserW(consoleToken,
                                  g_HostBinary.c_str(),
                                  cmdLine.data(),
                                  nullptr,
                                  nullptr,
                                  logHandle != INVALID_HANDLE_VALUE,
                                  CREATE_UNICODE_ENVIRONMENT | CREATE_NO_WINDOW |
                                      EXTENDED_STARTUPINFO_PRESENT,
                                  nullptr,
                                  workDir.empty() ? nullptr : workDir.c_str(),
                                  reinterpret_cast<LPSTARTUPINFOW>(&si),
                                  &pi)) {
            CloseHandle(consoleToken);
            CloseHandle(jobHandle);
            continue;
        }

        bool stillRunning = true;
        do {
            const std::array<HANDLE, 3> waits{g_StopEvent, pi.hProcess, g_SessionChangeEvent};
            switch (WaitForMultipleObjects(static_cast<DWORD>(waits.size()),
                                           waits.data(),
                                           FALSE,
                                           INFINITE)) {
            case WAIT_OBJECT_0 + 2:
                if (WTSGetActiveConsoleSessionId() == sessionId) {
                    stillRunning = true;
                    continue;
                }
                // Fall through on actual session change
            case WAIT_OBJECT_0:
                terminateSunshine(consoleToken, pi);
                stillRunning = false;
                break;
            case WAIT_OBJECT_0 + 1:
                stillRunning = false;
                break;
            default:
                SetEvent(g_StopEvent);
                terminateSunshine(consoleToken, pi);
                stillRunning = false;
                break;
            }
        } while (stillRunning);

        CloseHandle(pi.hThread);
        CloseHandle(pi.hProcess);
        CloseHandle(consoleToken);
        CloseHandle(jobHandle);
    }

    DeleteProcThreadAttributeList(si.lpAttributeList);
    HeapFree(GetProcessHeap(), 0, si.lpAttributeList);
    if (logHandle != INVALID_HANDLE_VALUE) {
        CloseHandle(logHandle);
    }
    CloseHandle(g_StopEvent);
    CloseHandle(g_SessionChangeEvent);

    g_Status.dwCurrentState = SERVICE_STOPPED;
    SetServiceStatus(g_StatusHandle, &g_Status);
}

void configureFirewallRules(const std::wstring& binaryPath, bool add)
{
    const std::wstring ruleName = L"Sunlight Host (Sunshine)";
    auto runNetsh = [](const std::wstring& args) {
        std::wstring cmd = L"netsh.exe " + args;
        STARTUPINFOW si{};
        si.cb = sizeof(si);
        PROCESS_INFORMATION pi{};
        if (CreateProcessW(nullptr,
                           cmd.data(),
                           nullptr,
                           nullptr,
                           FALSE,
                           CREATE_NO_WINDOW,
                           nullptr,
                           nullptr,
                           &si,
                           &pi)) {
            WaitForSingleObject(pi.hProcess, 10000);
            CloseHandle(pi.hProcess);
            CloseHandle(pi.hThread);
        }
    };

    runNetsh(L"advfirewall firewall delete rule name=" + quoteArg(ruleName));
    if (add && !binaryPath.empty()) {
        runNetsh(L"advfirewall firewall add rule name=" + quoteArg(ruleName) +
                 L" dir=in action=allow enable=yes program=" + quoteArg(binaryPath));
    }
}

bool stopServiceInternal(SC_HANDLE svc)
{
    SERVICE_STATUS_PROCESS ssp{};
    DWORD needed = 0;
    if (!QueryServiceStatusEx(svc, SC_STATUS_PROCESS_INFO, reinterpret_cast<LPBYTE>(&ssp), sizeof(ssp), &needed)) {
        return false;
    }
    if (ssp.dwCurrentState == SERVICE_STOPPED) {
        return true;
    }
    SERVICE_STATUS st{};
    ControlService(svc, SERVICE_CONTROL_STOP, &st);
    for (int i = 0; i < 40; ++i) {
        Sleep(250);
        if (QueryServiceStatusEx(svc, SC_STATUS_PROCESS_INFO, reinterpret_cast<LPBYTE>(&ssp), sizeof(ssp), &needed) &&
            ssp.dwCurrentState == SERVICE_STOPPED) {
            return true;
        }
    }
    return false;
}

bool startServiceInternal(SC_HANDLE svc)
{
    if (!StartServiceW(svc, 0, nullptr)) {
        const DWORD err = GetLastError();
        if (err != ERROR_SERVICE_ALREADY_RUNNING) {
            std::fprintf(stderr, "StartServiceW failed: %lu\n", err);
            return false;
        }
    }
    SERVICE_STATUS_PROCESS ssp{};
    DWORD needed = 0;
    for (int i = 0; i < 40; ++i) {
        if (QueryServiceStatusEx(svc, SC_STATUS_PROCESS_INFO, reinterpret_cast<LPBYTE>(&ssp), sizeof(ssp), &needed) &&
            ssp.dwCurrentState == SERVICE_RUNNING) {
            return true;
        }
        Sleep(250);
    }
    return false;
}

int cmdInstall(const std::wstring& binary,
               const std::wstring& config,
               const std::wstring& logPath,
               bool autoStart,
               bool startNow)
{
    if (binary.empty() || config.empty()) {
        std::fprintf(stderr, "--install requires --binary and --config\n");
        return 1;
    }
    const std::wstring selfPath = selfExecutablePath();
    std::wstring binPath = quoteArg(selfPath) + L" --run --binary " + quoteArg(binary) +
                           L" --config " + quoteArg(config);
    if (!logPath.empty()) {
        binPath += L" --log " + quoteArg(logPath);
    }

    SC_HANDLE scm = OpenSCManagerW(nullptr, nullptr, SC_MANAGER_ALL_ACCESS);
    if (!scm) {
        std::fprintf(stderr, "OpenSCManagerW failed (need Administrator): %lu\n", GetLastError());
        return 1;
    }

    const DWORD startType = autoStart ? SERVICE_AUTO_START : SERVICE_DEMAND_START;
    SC_HANDLE svc = OpenServiceW(scm, kServiceName, SERVICE_ALL_ACCESS);
    if (svc) {
        stopServiceInternal(svc);
        if (!ChangeServiceConfigW(svc,
                                  SERVICE_WIN32_OWN_PROCESS,
                                  startType,
                                  SERVICE_ERROR_NORMAL,
                                  binPath.c_str(),
                                  nullptr,
                                  nullptr,
                                  nullptr,
                                  nullptr,
                                  nullptr,
                                  kServiceDisplayName)) {
            std::fprintf(stderr, "ChangeServiceConfigW failed: %lu\n", GetLastError());
            CloseServiceHandle(svc);
            CloseServiceHandle(scm);
            return 1;
        }
    } else {
        svc = CreateServiceW(scm,
                             kServiceName,
                             kServiceDisplayName,
                             SERVICE_ALL_ACCESS,
                             SERVICE_WIN32_OWN_PROCESS,
                             startType,
                             SERVICE_ERROR_NORMAL,
                             binPath.c_str(),
                             nullptr,
                             nullptr,
                             nullptr,
                             nullptr,
                             nullptr);
        if (!svc) {
            std::fprintf(stderr, "CreateServiceW failed: %lu\n", GetLastError());
            CloseServiceHandle(scm);
            return 1;
        }
    }

    SERVICE_DESCRIPTIONW desc{const_cast<LPWSTR>(kServiceDescription)};
    ChangeServiceConfig2W(svc, SERVICE_CONFIG_DESCRIPTION, &desc);

    std::array<SC_ACTION, 3> actions{{
        {SC_ACTION_RESTART, 5000},
        {SC_ACTION_RESTART, 10000},
        {SC_ACTION_RESTART, 30000},
    }};
    SERVICE_FAILURE_ACTIONSW failureActions{};
    failureActions.dwResetPeriod = 86400;
    failureActions.cActions = static_cast<DWORD>(actions.size());
    failureActions.lpsaActions = actions.data();
    ChangeServiceConfig2W(svc, SERVICE_CONFIG_FAILURE_ACTIONS, &failureActions);

    configureFirewallRules(binary, true);

    bool ok = true;
    if (startNow) {
        ok = startServiceInternal(svc);
    }
    CloseServiceHandle(svc);
    CloseServiceHandle(scm);
    return ok ? 0 : 1;
}

int cmdUninstall()
{
    configureFirewallRules(L"", false);
    SC_HANDLE scm = OpenSCManagerW(nullptr, nullptr, SC_MANAGER_ALL_ACCESS);
    if (!scm) {
        std::fprintf(stderr, "OpenSCManagerW failed (need Administrator): %lu\n", GetLastError());
        return 1;
    }
    SC_HANDLE svc = OpenServiceW(scm, kServiceName, SERVICE_ALL_ACCESS);
    if (!svc) {
        CloseServiceHandle(scm);
        return 0;
    }
    stopServiceInternal(svc);
    BOOL deleted = DeleteService(svc);
    if (!deleted) {
        std::fprintf(stderr, "DeleteService failed: %lu\n", GetLastError());
    }
    CloseServiceHandle(svc);
    CloseServiceHandle(scm);
    return deleted ? 0 : 1;
}

int cmdControl(const std::wstring& verb)
{
    if (verb == L"status") {
        SC_HANDLE scm = OpenSCManagerW(nullptr, nullptr, SC_MANAGER_CONNECT);
        if (!scm) {
            std::printf("installed=0 state=unknown\n");
            return 0;
        }
        SC_HANDLE svc = OpenServiceW(scm, kServiceName, SERVICE_QUERY_STATUS);
        if (!svc) {
            std::printf("installed=0 state=not_installed\n");
            CloseServiceHandle(scm);
            return 0;
        }
        SERVICE_STATUS_PROCESS ssp{};
        DWORD needed = 0;
        const char* stateStr = "unknown";
        if (QueryServiceStatusEx(svc, SC_STATUS_PROCESS_INFO, reinterpret_cast<LPBYTE>(&ssp), sizeof(ssp), &needed)) {
            switch (ssp.dwCurrentState) {
            case SERVICE_RUNNING: stateStr = "running"; break;
            case SERVICE_START_PENDING: stateStr = "start_pending"; break;
            case SERVICE_STOP_PENDING: stateStr = "stop_pending"; break;
            case SERVICE_STOPPED: stateStr = "stopped"; break;
            default: stateStr = "other"; break;
            }
        }
        std::printf("installed=1 state=%s\n", stateStr);
        CloseServiceHandle(svc);
        CloseServiceHandle(scm);
        return 0;
    }

    SC_HANDLE scm = OpenSCManagerW(nullptr, nullptr, SC_MANAGER_CONNECT);
    if (!scm) {
        std::fprintf(stderr, "OpenSCManagerW failed: %lu\n", GetLastError());
        return 1;
    }
    SC_HANDLE svc = OpenServiceW(scm, kServiceName, SERVICE_START | SERVICE_STOP | SERVICE_QUERY_STATUS);
    if (!svc) {
        std::fprintf(stderr, "SunlightHostService is not installed\n");
        CloseServiceHandle(scm);
        return 1;
    }
    bool ok = false;
    if (verb == L"start") {
        ok = startServiceInternal(svc);
    } else if (verb == L"stop") {
        ok = stopServiceInternal(svc);
    } else if (verb == L"restart") {
        stopServiceInternal(svc);
        ok = startServiceInternal(svc);
    }
    CloseServiceHandle(svc);
    CloseServiceHandle(scm);
    return ok ? 0 : 1;
}

} // namespace

int main()
{
    int argc = 0;
    LPWSTR* argv = CommandLineToArgvW(GetCommandLineW(), &argc);
    if (!argv) {
        return 1;
    }

    std::wstring mode;
    std::wstring binary;
    std::wstring config;
    std::wstring logPath;
    bool autoStart = false;
    bool startNow = false;
    DWORD terminatePid = 0;

    for (int i = 1; i < argc; ++i) {
        const std::wstring arg = argv[i];
        if (arg == L"--help" || arg == L"-h") {
            LocalFree(argv);
            printHelp();
            return 0;
        } else if (arg == L"--install") {
            mode = L"install";
        } else if (arg == L"--uninstall") {
            mode = L"uninstall";
        } else if (arg == L"--start") {
            startNow = true;
        } else if (arg == L"--stop") {
            mode = L"stop";
        } else if (arg == L"--restart") {
            mode = L"restart";
        } else if (arg == L"--status") {
            mode = L"status";
        } else if (arg == L"--run") {
            mode = L"run";
        } else if (arg == L"--auto-start") {
            autoStart = true;
        } else if (arg == L"--binary" && i + 1 < argc) {
            binary = argv[++i];
        } else if (arg == L"--config" && i + 1 < argc) {
            config = argv[++i];
        } else if (arg == L"--log" && i + 1 < argc) {
            logPath = argv[++i];
        } else if (arg == L"--terminate" && i + 1 < argc) {
            mode = L"terminate";
            terminatePid = static_cast<DWORD>(_wtoi(argv[++i]));
        }
    }
    LocalFree(argv);

    if (mode.empty() && startNow) {
        mode = L"start";
    }

    if (mode == L"install") {
        return cmdInstall(binary, config, logPath, autoStart, startNow);
    } else if (mode == L"uninstall") {
        return cmdUninstall();
    } else if (mode == L"start" || mode == L"stop" || mode == L"restart" || mode == L"status") {
        return cmdControl(mode);
    } else if (mode == L"terminate") {
        return doGracefulTermination(terminatePid);
    } else if (mode == L"run") {
        if (binary.empty()) {
            return ERROR_INVALID_PARAMETER;
        }
        g_HostBinary = binary;
        g_HostConfig = config;
        g_LogPath = logPath;
        std::wstring svcName = kServiceName;
        const std::array<SERVICE_TABLE_ENTRYW, 2> table{{
            {svcName.data(), serviceMain},
            {nullptr, nullptr},
        }};
        return StartServiceCtrlDispatcherW(table.data()) ? 0 : static_cast<int>(GetLastError());
    }

    printHelp();
    return 0;
}
