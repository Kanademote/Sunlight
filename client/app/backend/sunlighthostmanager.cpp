#include "sunlighthostmanager.h"
#include "dpapisecret.h"

#include <QCoreApplication>
#include <QDir>
#include <QFile>
#include <QFileInfo>
#include <QHostInfo>
#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>
#include <QMap>
#include <QSet>
#include <QNetworkReply>
#include <QNetworkRequest>
#include <QRandomGenerator>
#include <QSettings>
#include <QSslError>
#include <QStandardPaths>
#include <QTextStream>
#include <QUrl>

#ifdef Q_OS_WIN32
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <Windows.h>
#include <ShlObj.h>
#include <shellapi.h>
#endif

namespace {
constexpr const char* SETTINGS_GROUP = "SunlightHost";
}

SunlightHostManager* SunlightHostManager::instance()
{
    static SunlightHostManager* s_Instance = new SunlightHostManager();
    return s_Instance;
}

SunlightHostManager::SunlightHostManager(QObject* parent)
    : QObject(parent),
      m_Process(new QProcess(this)),
      m_Nam(new QNetworkAccessManager(this)),
      m_PollTimer(new QTimer(this))
{
    QSettings settings;
    settings.beginGroup(SETTINGS_GROUP);
    m_CustomBinaryPath = settings.value("binaryPath").toString();
    m_BasePort = qBound(1030, settings.value("basePort", 47989).toInt(), 65500);
    m_HostDisplayName = settings.value("hostDisplayName", QHostInfo::localHostName()).toString().trimmed();
    if (m_HostDisplayName.isEmpty()) {
        m_HostDisplayName = QHostInfo::localHostName();
    }
    m_HostEncoder = settings.value("hostEncoder").toString().trimmed();
    m_HostCaptureMethod = settings.value("hostCaptureMethod").toString().trimmed();
    m_HostQualityPreset = settings.value("hostQualityPreset", QStringLiteral("balanced")).toString().trimmed().toLower();
    if (m_HostQualityPreset != QStringLiteral("speed")
        && m_HostQualityPreset != QStringLiteral("balanced")
        && m_HostQualityPreset != QStringLiteral("ultra")) {
        m_HostQualityPreset = QStringLiteral("balanced");
    }
    m_AutoStart = settings.value("autoStart", false).toBool();
    m_UseSystemService = settings.value("useSystemService", false).toBool();
    bool legacyPlain = false;
    m_ApiPassword = SunlightSecret::unprotectSecret(settings.value("apiPassword").toString(), &legacyPlain);
    if (legacyPlain && !m_ApiPassword.isEmpty()) {
        settings.setValue("apiPassword", SunlightSecret::protectSecret(m_ApiPassword));
    }
    m_CredsProvisioned = settings.value("credsProvisioned", false).toBool();
    settings.endGroup();

    m_ResolvedBinaryPath = detectHostBinary();
    m_ServiceBinaryPath = detectServiceBinary();
    refreshServiceState();

    connect(m_Process, &QProcess::started, this, &SunlightHostManager::handleProcessStarted);
    connect(m_Process, QOverload<int, QProcess::ExitStatus>::of(&QProcess::finished),
            this, &SunlightHostManager::handleProcessFinished);
    connect(m_Process, &QProcess::errorOccurred, this, &SunlightHostManager::handleProcessError);

    connect(m_Nam, &QNetworkAccessManager::sslErrors, this,
            [](QNetworkReply* reply, const QList<QSslError>&) {
                // Localhost-only management API uses Sunshine's self-signed certificate
                const QString host = reply->url().host();
                if (host == QStringLiteral("127.0.0.1") || host == QStringLiteral("localhost")) {
                    reply->ignoreSslErrors();
                }
            });

    m_PollTimer->setInterval(2500);
    connect(m_PollTimer, &QTimer::timeout, this, &SunlightHostManager::refreshStatus);
    if (m_ServiceRunning) {
        m_PollTimer->start();
    }

    if (QCoreApplication::instance()) {
        connect(QCoreApplication::instance(), &QCoreApplication::aboutToQuit,
                this, &SunlightHostManager::handleAboutToQuit);
    }

    if (m_AutoStart && hostInstalled() && !hostRunning()) {
        QTimer::singleShot(300, this, &SunlightHostManager::startHost);
    }
}

SunlightHostManager::~SunlightHostManager()
{
    handleAboutToQuit();
}

QString SunlightHostManager::dataDirPath() const
{
    QString base = QStandardPaths::writableLocation(QStandardPaths::AppLocalDataLocation);
    if (base.isEmpty()) {
        base = QDir::homePath() + QStringLiteral("/.sunlight");
    }
    QDir dir(base);
    QString hostDir = dir.filePath(QStringLiteral("host"));
    QDir().mkpath(hostDir);
    return hostDir;
}

QString SunlightHostManager::configFilePath() const
{
    return QDir(dataDirPath()).filePath(QStringLiteral("sunshine.conf"));
}

QString SunlightHostManager::detectHostBinary() const
{
    if (!m_CustomBinaryPath.isEmpty() && QFileInfo::exists(m_CustomBinaryPath)) {
        return m_CustomBinaryPath;
    }

    const QString appDir = QCoreApplication::applicationDirPath();
#ifdef Q_OS_WIN32
    const QString exeName = QStringLiteral("sunshine.exe");
#else
    const QString exeName = QStringLiteral("sunshine");
#endif

    const QStringList candidates = {
        QDir(appDir).filePath(QStringLiteral("host/") + exeName),
        QDir(appDir).filePath(exeName),
    };
    for (const QString& candidate : candidates) {
        if (QFileInfo::exists(candidate)) {
            return candidate;
        }
    }

    QString fromPath = QStandardPaths::findExecutable(QStringLiteral("sunshine"));
    return fromPath;
}

bool SunlightHostManager::hostInstalled() const
{
    return !m_ResolvedBinaryPath.isEmpty() && QFileInfo::exists(m_ResolvedBinaryPath);
}

bool SunlightHostManager::hostRunning() const
{
    if (m_Process && m_Process->state() == QProcess::Running) {
        return true;
    }
    return m_ServiceInstalled && m_ServiceRunning;
}

QString SunlightHostManager::hostStateText() const
{
    if (!hostInstalled()) {
        return tr("Host Binary Not Found");
    }
    if (m_ServiceRunning) {
        return tr("Running (SYSTEM Service)");
    }
    if (!m_Process) {
        return tr("Stopped");
    }
    switch (m_Process->state()) {
    case QProcess::Starting:
        return tr("Starting...");
    case QProcess::Running:
        return tr("Running");
    case QProcess::NotRunning:
    default:
        return tr("Stopped");
    }
}

QString SunlightHostManager::detectServiceBinary() const
{
#ifdef Q_OS_WIN32
    const QString appDir = QCoreApplication::applicationDirPath();
    const QStringList candidates = {
        QDir(appDir).filePath(QStringLiteral("host/sunlight-host-svc.exe")),
        QDir(appDir).filePath(QStringLiteral("sunlight-host-svc.exe")),
    };
    for (const QString& candidate : candidates) {
        if (QFileInfo::exists(candidate)) {
            return candidate;
        }
    }
#endif
    return QString();
}

bool SunlightHostManager::elevatedServiceAvailable() const
{
    return !m_ServiceBinaryPath.isEmpty() && QFileInfo::exists(m_ServiceBinaryPath);
}

bool SunlightHostManager::useSystemService() const
{
    return m_UseSystemService;
}

void SunlightHostManager::setUseSystemService(bool enabled)
{
    if (m_UseSystemService == enabled) {
        return;
    }
    m_UseSystemService = enabled;
    QSettings settings;
    settings.beginGroup(SETTINGS_GROUP);
    settings.setValue("useSystemService", m_UseSystemService);
    settings.endGroup();
    emit configChanged();
}

void SunlightHostManager::refreshServiceState()
{
    bool installed = false;
    bool running = false;
#ifdef Q_OS_WIN32
    SC_HANDLE scm = OpenSCManagerW(nullptr, nullptr, SC_MANAGER_CONNECT);
    if (scm) {
        SC_HANDLE svc = OpenServiceW(scm, L"SunlightHostService", SERVICE_QUERY_STATUS);
        if (svc) {
            installed = true;
            SERVICE_STATUS_PROCESS ssp{};
            DWORD needed = 0;
            if (QueryServiceStatusEx(svc, SC_STATUS_PROCESS_INFO, reinterpret_cast<LPBYTE>(&ssp), sizeof(ssp), &needed)) {
                running = (ssp.dwCurrentState == SERVICE_RUNNING || ssp.dwCurrentState == SERVICE_START_PENDING);
            }
            CloseServiceHandle(svc);
        }
        CloseServiceHandle(scm);
    }
#endif
    const bool changed = (installed != m_ServiceInstalled) || (running != m_ServiceRunning);
    m_ServiceInstalled = installed;
    m_ServiceRunning = running;
    if (m_ServiceRunning && !m_PollTimer->isActive()) {
        m_PollTimer->start();
    }
    if (changed) {
        emit statusChanged();
    }
}

bool SunlightHostManager::runServiceHelper(const QStringList& args, bool requireAdmin, QString* outError)
{
#ifndef Q_OS_WIN32
    Q_UNUSED(args)
    Q_UNUSED(requireAdmin)
    if (outError) *outError = tr("Windows service control is only available on Windows.");
    return false;
#else
    m_ServiceBinaryPath = detectServiceBinary();
    if (!elevatedServiceAvailable()) {
        if (outError) *outError = tr("sunlight-host-svc.exe not found alongside Sunlight.");
        return false;
    }

    auto quoteWinArg = [](const QString& s) {
        QString out = s;
        out.replace(QLatin1Char('"'), QStringLiteral("\\\""));
        return QLatin1Char('"') + out + QLatin1Char('"');
    };

    if (!requireAdmin || IsUserAnAdmin()) {
        QProcess proc;
        proc.setProcessChannelMode(QProcess::MergedChannels);
        proc.start(m_ServiceBinaryPath, args);
        if (!proc.waitForFinished(25000) || proc.exitCode() != 0) {
            if (outError) {
                const QString detail = QString::fromUtf8(proc.readAllStandardOutput()).trimmed();
                *outError = detail.isEmpty() ? tr("Service helper failed (code %1)").arg(proc.exitCode()) : detail;
            }
            return false;
        }
        return true;
    }

    QStringList quoted;
    quoted.reserve(args.size());
    for (const QString& a : args) {
        quoted.append(quoteWinArg(a));
    }
    const std::wstring exeW = QDir::toNativeSeparators(m_ServiceBinaryPath).toStdWString();
    const std::wstring paramsW = quoted.join(QLatin1Char(' ')).toStdWString();

    SHELLEXECUTEINFOW sei{};
    sei.cbSize = sizeof(sei);
    sei.fMask = SEE_MASK_NOCLOSEPROCESS;
    sei.lpVerb = L"runas";
    sei.lpFile = exeW.c_str();
    sei.lpParameters = paramsW.c_str();
    sei.nShow = SW_HIDE;

    if (!ShellExecuteExW(&sei)) {
        if (outError) *outError = tr("Elevation canceled or denied.");
        return false;
    }
    DWORD exitCode = 1;
    if (sei.hProcess) {
        WaitForSingleObject(sei.hProcess, 25000);
        GetExitCodeProcess(sei.hProcess, &exitCode);
        CloseHandle(sei.hProcess);
    }
    if (exitCode != 0) {
        if (outError) *outError = tr("Elevated service helper exited with code %1").arg(exitCode);
        return false;
    }
    return true;
#endif
}

QString SunlightHostManager::hostBinaryPath() const
{
    return m_ResolvedBinaryPath;
}

void SunlightHostManager::setHostBinaryPath(const QString& path)
{
    QString trimmed = path.trimmed();
    if (m_CustomBinaryPath == trimmed) {
        return;
    }
    m_CustomBinaryPath = trimmed;
    QSettings settings;
    settings.beginGroup(SETTINGS_GROUP);
    settings.setValue("binaryPath", m_CustomBinaryPath);
    settings.endGroup();

    m_ResolvedBinaryPath = detectHostBinary();
    emit configChanged();
    emit statusChanged();
}

int SunlightHostManager::hostBasePort() const
{
    return m_BasePort;
}

void SunlightHostManager::setHostBasePort(int port)
{
    int clamped = qBound(1030, port, 65500);
    if (m_BasePort == clamped) {
        return;
    }
    m_BasePort = clamped;
    QSettings settings;
    settings.beginGroup(SETTINGS_GROUP);
    settings.setValue("basePort", m_BasePort);
    settings.endGroup();
    emit configChanged();
}

bool SunlightHostManager::autoStartHost() const
{
    return m_AutoStart;
}

QString SunlightHostManager::hostDisplayName() const
{
    return m_HostDisplayName;
}

void SunlightHostManager::setHostDisplayName(const QString& name)
{
    const QString trimmed = name.trimmed().isEmpty() ? QHostInfo::localHostName() : name.trimmed();
    if (m_HostDisplayName == trimmed) {
        return;
    }
    m_HostDisplayName = trimmed;
    QSettings settings;
    settings.beginGroup(SETTINGS_GROUP);
    settings.setValue("hostDisplayName", m_HostDisplayName);
    settings.endGroup();
    emit configChanged();
}

QString SunlightHostManager::hostEncoder() const
{
    return m_HostEncoder;
}

void SunlightHostManager::setHostEncoder(const QString& encoder)
{
    const QString trimmed = encoder.trimmed();
    if (m_HostEncoder == trimmed) {
        return;
    }
    m_HostEncoder = trimmed;
    QSettings settings;
    settings.beginGroup(SETTINGS_GROUP);
    settings.setValue("hostEncoder", m_HostEncoder);
    settings.endGroup();
    emit configChanged();
}

QString SunlightHostManager::hostCaptureMethod() const
{
    return m_HostCaptureMethod;
}

void SunlightHostManager::setHostCaptureMethod(const QString& method)
{
    const QString trimmed = method.trimmed();
    if (m_HostCaptureMethod == trimmed) {
        return;
    }
    m_HostCaptureMethod = trimmed;
    QSettings settings;
    settings.beginGroup(SETTINGS_GROUP);
    settings.setValue("hostCaptureMethod", m_HostCaptureMethod);
    settings.endGroup();
    emit configChanged();
}

QString SunlightHostManager::hostQualityPreset() const
{
    return m_HostQualityPreset;
}

void SunlightHostManager::setHostQualityPreset(const QString& preset)
{
    QString clean = preset.trimmed().toLower();
    if (clean != QStringLiteral("speed")
        && clean != QStringLiteral("balanced")
        && clean != QStringLiteral("ultra")) {
        clean = QStringLiteral("balanced");
    }
    if (m_HostQualityPreset == clean) {
        return;
    }
    m_HostQualityPreset = clean;
    QSettings settings;
    settings.beginGroup(SETTINGS_GROUP);
    settings.setValue("hostQualityPreset", m_HostQualityPreset);
    settings.endGroup();
    emit configChanged();
}

void SunlightHostManager::setAutoStartHost(bool enabled)
{
    if (m_AutoStart == enabled) {
        return;
    }
    m_AutoStart = enabled;
    QSettings settings;
    settings.beginGroup(SETTINGS_GROUP);
    settings.setValue("autoStart", m_AutoStart);
    settings.endGroup();
    emit configChanged();
}

QString SunlightHostManager::webUiUrl() const
{
    return QStringLiteral("https://127.0.0.1:%1").arg(m_BasePort + 1);
}

QString SunlightHostManager::ensureApiPassword()
{
    if (!m_ApiPassword.isEmpty()) {
        return m_ApiPassword;
    }
    static const char kCharset[] = "ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789";
    QString generated;
    generated.reserve(20);
    for (int i = 0; i < 20; ++i) {
        const quint32 idx = QRandomGenerator::global()->bounded(static_cast<quint32>(sizeof(kCharset) - 1));
        generated.append(QLatin1Char(kCharset[idx]));
    }
    m_ApiPassword = generated;
    QSettings settings;
    settings.beginGroup(SETTINGS_GROUP);
    settings.setValue("apiPassword", SunlightSecret::protectSecret(m_ApiPassword));
    settings.endGroup();
    return m_ApiPassword;
}

bool SunlightHostManager::ensureManagedConfigAndCreds(const QString& binPath)
{
    const QString hostDir = dataDirPath();
    const QString confPath = configFilePath();
    const QString statePath = QDir(hostDir).filePath(QStringLiteral("sunshine_state.json"));
    const QString credsPath = QDir(hostDir).filePath(QStringLiteral("sunshine_credentials.json"));
    const QString certPath = QDir(hostDir).filePath(QStringLiteral("cacert.pem"));
    const QString pkeyPath = QDir(hostDir).filePath(QStringLiteral("cakey.pem"));
    const QString logPath = QDir(hostDir).filePath(QStringLiteral("sunshine.log"));

    const QString displayName = m_HostDisplayName.trimmed().isEmpty()
            ? QHostInfo::localHostName()
            : m_HostDisplayName.trimmed();

    QMap<QString, QString> managedValues = {
        { QStringLiteral("system_tray"), QStringLiteral("disabled") },
        { QStringLiteral("port"), QString::number(m_BasePort) },
        { QStringLiteral("sunshine_name"), displayName },
        { QStringLiteral("origin_web_ui_allowed"), QStringLiteral("pc") },
        { QStringLiteral("file_state"), QDir::toNativeSeparators(statePath) },
        { QStringLiteral("credentials_file"), QDir::toNativeSeparators(credsPath) },
        { QStringLiteral("cert"), QDir::toNativeSeparators(certPath) },
        { QStringLiteral("pkey"), QDir::toNativeSeparators(pkeyPath) },
        { QStringLiteral("log_path"), QDir::toNativeSeparators(logPath) },
    };
    if (!m_HostEncoder.isEmpty()) {
        managedValues.insert(QStringLiteral("encoder"), m_HostEncoder);
    }
    if (!m_HostCaptureMethod.isEmpty()) {
        managedValues.insert(QStringLiteral("capture"), m_HostCaptureMethod);
    }

    // Streaming sharpness & latency defaults (UU-Remote aligned host tuning)
    managedValues.insert(QStringLiteral("hevc_mode"), QStringLiteral("2"));
    managedValues.insert(QStringLiteral("fec_percentage"), QStringLiteral("10"));
    managedValues.insert(QStringLiteral("nvenc_vbv_increase"), QStringLiteral("0"));
    managedValues.insert(QStringLiteral("min_threads"), QStringLiteral("2"));
    if (m_HostQualityPreset == QStringLiteral("speed")) {
        managedValues.insert(QStringLiteral("nvenc_preset"), QStringLiteral("1"));
        managedValues.insert(QStringLiteral("nvenc_spatial_aq"), QStringLiteral("disabled"));
        managedValues.insert(QStringLiteral("nvenc_twopass"), QStringLiteral("quarter_res"));
        managedValues.insert(QStringLiteral("qp"), QStringLiteral("26"));
    } else if (m_HostQualityPreset == QStringLiteral("ultra")) {
        managedValues.insert(QStringLiteral("nvenc_preset"), QStringLiteral("6"));
        managedValues.insert(QStringLiteral("nvenc_spatial_aq"), QStringLiteral("enabled"));
        managedValues.insert(QStringLiteral("nvenc_twopass"), QStringLiteral("full_res"));
        managedValues.insert(QStringLiteral("qp"), QStringLiteral("18"));
    } else {
        managedValues.insert(QStringLiteral("nvenc_preset"), QStringLiteral("4"));
        managedValues.insert(QStringLiteral("nvenc_spatial_aq"), QStringLiteral("enabled"));
        managedValues.insert(QStringLiteral("nvenc_twopass"), QStringLiteral("quarter_res"));
        managedValues.insert(QStringLiteral("qp"), QStringLiteral("22"));
    }

    QStringList existingLines;
    if (QFileInfo::exists(confPath)) {
        QFile inFile(confPath);
        if (inFile.open(QIODevice::ReadOnly | QIODevice::Text)) {
            QTextStream in(&inFile);
            while (!in.atEnd()) {
                existingLines.append(in.readLine());
            }
            inFile.close();
        }
    }

    QSet<QString> writtenKeys;
    QStringList mergedLines;
    mergedLines.reserve(existingLines.size() + managedValues.size() + 2);
    for (const QString& rawLine : existingLines) {
        const QString trimmed = rawLine.trimmed();
        if (trimmed.isEmpty() || trimmed.startsWith(QLatin1Char('#')) || trimmed.startsWith(QLatin1Char(';'))) {
            mergedLines.append(rawLine);
            continue;
        }
        const int eqIdx = rawLine.indexOf(QLatin1Char('='));
        if (eqIdx <= 0) {
            mergedLines.append(rawLine);
            continue;
        }
        const QString key = rawLine.left(eqIdx).trimmed();
        if ((key == QStringLiteral("encoder") && m_HostEncoder.isEmpty()) ||
            (key == QStringLiteral("capture") && m_HostCaptureMethod.isEmpty())) {
            continue;
        } else if (managedValues.contains(key)) {
            if (!writtenKeys.contains(key)) {
                mergedLines.append(key + QStringLiteral(" = ") + managedValues.value(key));
                writtenKeys.insert(key);
            }
        } else {
            mergedLines.append(rawLine);
        }
    }

    for (auto it = managedValues.constBegin(); it != managedValues.constEnd(); ++it) {
        if (!writtenKeys.contains(it.key())) {
            mergedLines.append(it.key() + QStringLiteral(" = ") + it.value());
        }
    }

    QFile file(confPath);
    if (!file.open(QIODevice::WriteOnly | QIODevice::Truncate | QIODevice::Text)) {
        m_LastError = tr("Failed to write Sunshine config at %1").arg(confPath);
        return false;
    }
    QTextStream out(&file);
    for (const QString& line : mergedLines) {
        out << line << '\n';
    }
    file.close();

    const QString pass = ensureApiPassword();
    if (!m_CredsProvisioned || !QFileInfo::exists(credsPath)) {
        QProcess credsProc;
        credsProc.setWorkingDirectory(QFileInfo(binPath).absolutePath());
        credsProc.start(binPath, { confPath, QStringLiteral("--creds"), m_ApiUser, pass });
        if (!credsProc.waitForFinished(10000) || credsProc.exitCode() != 0) {
            qWarning() << "[SunlightHost] --creds exited with" << credsProc.exitCode()
                       << credsProc.readAllStandardError();
        } else {
            m_CredsProvisioned = true;
            QSettings settings;
            settings.beginGroup(SETTINGS_GROUP);
            settings.setValue("credsProvisioned", true);
            settings.endGroup();
        }
    }
    return true;
}

void SunlightHostManager::redetectHostBinary()
{
    m_ResolvedBinaryPath = detectHostBinary();
    m_ServiceBinaryPath = detectServiceBinary();
    refreshServiceState();
    emit configChanged();
    emit statusChanged();
}

void SunlightHostManager::installSystemService()
{
    m_ResolvedBinaryPath = detectHostBinary();
    if (!hostInstalled()) {
        m_LastError = tr("Sunshine host executable not found.");
        emit statusChanged();
        return;
    }
    m_LastError.clear();
    if (!ensureManagedConfigAndCreds(m_ResolvedBinaryPath)) {
        emit statusChanged();
        return;
    }
    if (m_Process && m_Process->state() != QProcess::NotRunning) {
        stopHost();
    }
    const QString svcLog = QDir(dataDirPath()).filePath(QStringLiteral("sunlight-host-svc.log"));
    QStringList args = {
        QStringLiteral("--install"),
        QStringLiteral("--binary"), QDir::toNativeSeparators(m_ResolvedBinaryPath),
        QStringLiteral("--config"), QDir::toNativeSeparators(configFilePath()),
        QStringLiteral("--log"), QDir::toNativeSeparators(svcLog),
        QStringLiteral("--start"),
    };
    if (m_AutoStart) {
        args.append(QStringLiteral("--auto-start"));
    }
    QString err;
    if (!runServiceHelper(args, true, &err)) {
        m_LastError = err;
    } else {
        setUseSystemService(true);
    }
    refreshServiceState();
    emit statusChanged();
}

void SunlightHostManager::uninstallSystemService()
{
    m_LastError.clear();
    QString err;
    if (!runServiceHelper({ QStringLiteral("--uninstall") }, true, &err)) {
        m_LastError = err;
    } else {
        setUseSystemService(false);
    }
    refreshServiceState();
    emit statusChanged();
}

void SunlightHostManager::startHost()
{
    m_ResolvedBinaryPath = detectHostBinary();
    refreshServiceState();
    if (!hostInstalled()) {
        m_LastError = tr("Sunshine host executable not found. Place it in host/sunshine.exe or configure its path.");
        emit statusChanged();
        return;
    }
    m_LastError.clear();
    if (!ensureManagedConfigAndCreds(m_ResolvedBinaryPath)) {
        emit statusChanged();
        return;
    }

    if (m_UseSystemService && m_ServiceInstalled) {
        if (!m_ServiceRunning) {
            QString err;
            if (!runServiceHelper({ QStringLiteral("--start") }, true, &err)) {
                m_LastError = err;
            }
            refreshServiceState();
        }
        if (m_ServiceRunning) {
            m_PollTimer->start();
            QTimer::singleShot(800, this, &SunlightHostManager::refreshStatus);
        }
        emit statusChanged();
        return;
    }

    if (m_Process->state() != QProcess::NotRunning) {
        return;
    }
    m_ShuttingDown = false;
    m_Process->setWorkingDirectory(QFileInfo(m_ResolvedBinaryPath).absolutePath());
    m_Process->setProcessChannelMode(QProcess::MergedChannels);
    m_Process->start(m_ResolvedBinaryPath, { configFilePath() });
    emit statusChanged();
}

void SunlightHostManager::stopHost()
{
    m_PollTimer->stop();
    refreshServiceState();
    if (m_ServiceInstalled && m_ServiceRunning) {
        QString err;
        if (!runServiceHelper({ QStringLiteral("--stop") }, true, &err)) {
            m_LastError = err;
        }
        refreshServiceState();
    }
    if (m_Process && m_Process->state() != QProcess::NotRunning) {
        m_ShuttingDown = true;
        m_Process->terminate();
        if (!m_Process->waitForFinished(3500)) {
            m_Process->kill();
            m_Process->waitForFinished(2000);
        }
    }
    emit statusChanged();
}

void SunlightHostManager::restartHost()
{
    stopHost();
    startHost();
}

void SunlightHostManager::handleProcessStarted()
{
    m_PollTimer->start();
    QTimer::singleShot(800, this, &SunlightHostManager::refreshStatus);
    emit statusChanged();
}

void SunlightHostManager::handleProcessFinished(int exitCode, QProcess::ExitStatus exitStatus)
{
    m_PollTimer->stop();
    if (!m_ShuttingDown && (exitStatus == QProcess::CrashExit || exitCode != 0)) {
        const QByteArray tail = m_Process->readAllStandardOutput();
        m_LastError = tr("Sunshine exited unexpectedly (code %1)").arg(exitCode);
        if (!tail.isEmpty()) {
            m_RecentLogs = QString::fromUtf8(tail.right(8192));
        }
    }
    m_ShuttingDown = false;
    emit statusChanged();
}

void SunlightHostManager::handleProcessError(QProcess::ProcessError)
{
    if (!m_ShuttingDown) {
        m_LastError = m_Process->errorString();
        emit statusChanged();
    }
}

void SunlightHostManager::handleAboutToQuit()
{
    // Intentionally leave SunlightHostService running on quit if user chose persistent service mode;
    // only terminate child user-mode host process.
    if (m_Process && m_Process->state() != QProcess::NotRunning) {
        m_PollTimer->stop();
        m_ShuttingDown = true;
        m_Process->terminate();
        if (!m_Process->waitForFinished(3500)) {
            m_Process->kill();
            m_Process->waitForFinished(2000);
        }
    }
}

QNetworkRequest SunlightHostManager::makeApiRequest(const QString& path) const
{
    QUrl url(webUiUrl() + path);
    QNetworkRequest req(url);
    req.setTransferTimeout(3000);
    const QByteArray creds = (m_ApiUser + QLatin1Char(':') + m_ApiPassword).toUtf8().toBase64();
    req.setRawHeader("Authorization", "Basic " + creds);
    req.setHeader(QNetworkRequest::ContentTypeHeader, QStringLiteral("application/json"));
    return req;
}

void SunlightHostManager::pollApiJson(const QString& path, std::function<void(bool, const QByteArray&)> cb)
{
    QNetworkReply* reply = m_Nam->get(makeApiRequest(path));
    connect(reply, &QNetworkReply::finished, this, [reply, cb = std::move(cb)]() {
        const bool ok = reply->error() == QNetworkReply::NoError;
        const QByteArray body = reply->readAll();
        reply->deleteLater();
        cb(ok, body);
    });
}

void SunlightHostManager::postApiJson(const QString& path, const QByteArray& body, std::function<void(bool, int, const QByteArray&)> cb)
{
    QNetworkReply* reply = m_Nam->post(makeApiRequest(path), body);
    connect(reply, &QNetworkReply::finished, this, [reply, cb = std::move(cb)]() {
        const int code = reply->attribute(QNetworkRequest::HttpStatusCodeAttribute).toInt();
        const bool ok = reply->error() == QNetworkReply::NoError && code >= 200 && code < 300;
        const QByteArray resp = reply->readAll();
        reply->deleteLater();
        cb(ok, code, resp);
    });
}

void SunlightHostManager::deleteApiJson(const QString& path, std::function<void(bool, int, const QByteArray&)> cb)
{
    QNetworkReply* reply = m_Nam->deleteResource(makeApiRequest(path));
    connect(reply, &QNetworkReply::finished, this, [reply, cb = std::move(cb)]() {
        const int code = reply->attribute(QNetworkRequest::HttpStatusCodeAttribute).toInt();
        const bool ok = reply->error() == QNetworkReply::NoError && code >= 200 && code < 300;
        const QByteArray resp = reply->readAll();
        reply->deleteLater();
        cb(ok, code, resp);
    });
}

void SunlightHostManager::refreshStatus()
{
    refreshServiceState();
    if (!hostRunning()) {
        if (!m_PendingPairings.isEmpty()) {
            m_PendingPairings.clear();
            m_SeenPairingIds.clear();
            emit statusChanged();
        }
        return;
    }

    pollApiJson(QStringLiteral("/api/pin"), [this](bool ok, const QByteArray& body) {
        if (!ok) {
            return;
        }
        const QJsonObject obj = QJsonDocument::fromJson(body).object();
        QVariantList list;
        QSet<QString> currentIds;
        struct NewReq { QString id; QString name; QString addr; };
        QList<NewReq> newlyDetected;

        const QJsonArray arr = obj.value(QStringLiteral("pairings")).toArray();
        for (const QJsonValue& v : arr) {
            const QVariantMap map = v.toObject().toVariantMap();
            list.append(map);
            const QString id = map.value(QStringLiteral("id")).toString();
            if (!id.isEmpty()) {
                currentIds.insert(id);
                if (!m_SeenPairingIds.contains(id)) {
                    m_SeenPairingIds.insert(id);
                    newlyDetected.append({
                        id,
                        map.value(QStringLiteral("name")).toString(),
                        map.value(QStringLiteral("address")).toString()
                    });
                }
            }
        }
        m_SeenPairingIds.intersect(currentIds);
        m_PendingPairings = list;
        emit statusChanged();

        for (const auto& req : newlyDetected) {
            emit newPairingRequestDetected(req.id, req.name, req.addr);
        }
    });

    pollApiJson(QStringLiteral("/api/clients/list"), [this](bool ok, const QByteArray& body) {
        if (!ok) {
            return;
        }
        const QJsonObject obj = QJsonDocument::fromJson(body).object();
        QVariantList list;
        const QJsonArray arr = obj.value(QStringLiteral("named_certs")).toArray();
        for (const QJsonValue& v : arr) {
            list.append(v.toObject().toVariantMap());
        }
        m_PairedClients = list;
        emit statusChanged();
    });

    pollApiJson(QStringLiteral("/api/apps"), [this](bool ok, const QByteArray& body) {
        if (!ok) {
            return;
        }
        const QJsonObject obj = QJsonDocument::fromJson(body).object();
        QVariantList list;
        const QJsonArray arr = obj.value(QStringLiteral("apps")).toArray();
        for (const QJsonValue& v : arr) {
            list.append(v.toObject().toVariantMap());
        }
        m_Apps = list;
        emit statusChanged();
    });

    pollApiJson(QStringLiteral("/api/logs"), [this](bool ok, const QByteArray& body) {
        if (!ok) {
            return;
        }
        const QString text = QString::fromUtf8(body);
        m_RecentLogs = text.right(12000);
        emit statusChanged();
    });
}

void SunlightHostManager::submitPin(const QString& pin, const QString& pairingId, const QString& clientName)
{
    QString effectivePairingId = pairingId.trimmed();
    if (effectivePairingId.isEmpty() && !m_PendingPairings.isEmpty()) {
        effectivePairingId = m_PendingPairings.first().toMap().value(QStringLiteral("id")).toString();
    }
    if (effectivePairingId.isEmpty()) {
        emit pinResult(false, tr("No pending pairing request detected. Initiate pairing from the client first."));
        return;
    }

    QJsonObject payload;
    payload.insert(QStringLiteral("pin"), pin.trimmed());
    payload.insert(QStringLiteral("pairing_id"), effectivePairingId);
    payload.insert(QStringLiteral("name"), clientName.trimmed().isEmpty() ? QStringLiteral("Sunlight Client") : clientName.trimmed());

    postApiJson(QStringLiteral("/api/pin"), QJsonDocument(payload).toJson(QJsonDocument::Compact),
                [this](bool ok, int code, const QByteArray& resp) {
                    const QJsonObject obj = QJsonDocument::fromJson(resp).object();
                    const bool accepted = ok && obj.value(QStringLiteral("status")).toBool(true);
                    if (accepted) {
                        emit pinResult(true, tr("Client paired successfully."));
                        refreshStatus();
                    } else {
                        const QString err = obj.value(QStringLiteral("error")).toString(
                            tr("Pairing failed (HTTP %1)").arg(code));
                        emit pinResult(false, err);
                    }
                });
}

void SunlightHostManager::rejectPairing(const QString& pairingId)
{
    QString effectivePairingId = pairingId.trimmed();
    if (effectivePairingId.isEmpty() && !m_PendingPairings.isEmpty()) {
        effectivePairingId = m_PendingPairings.first().toMap().value(QStringLiteral("id")).toString();
    }
    if (effectivePairingId.isEmpty()) {
        return;
    }

    QJsonObject payload;
    payload.insert(QStringLiteral("pairing_id"), effectivePairingId);
    const QByteArray body = QJsonDocument(payload).toJson(QJsonDocument::Compact);

    QNetworkReply* reply = m_Nam->sendCustomRequest(makeApiRequest(QStringLiteral("/api/pin")),
                                                  QByteArrayLiteral("DELETE"),
                                                  body);
    connect(reply, &QNetworkReply::finished, this, [this, reply]() {
        const int code = reply->attribute(QNetworkRequest::HttpStatusCodeAttribute).toInt();
        const bool ok = reply->error() == QNetworkReply::NoError && code >= 200 && code < 300;
        reply->deleteLater();
        if (ok) {
            emit pinResult(false, tr("Pairing request rejected."));
        }
        refreshStatus();
    });
}

void SunlightHostManager::unpairClient(const QString& uuid)
{
    QJsonObject payload;
    payload.insert(QStringLiteral("uuid"), uuid);
    postApiJson(QStringLiteral("/api/clients/unpair"), QJsonDocument(payload).toJson(QJsonDocument::Compact),
                [this](bool, int, const QByteArray&) {
                    refreshStatus();
                });
}

void SunlightHostManager::setClientEnabled(const QString& uuid, bool enabled)
{
    QJsonObject payload;
    payload.insert(QStringLiteral("uuid"), uuid);
    payload.insert(QStringLiteral("enabled"), enabled);
    postApiJson(QStringLiteral("/api/clients/update"), QJsonDocument(payload).toJson(QJsonDocument::Compact),
                [this](bool, int, const QByteArray&) {
                    refreshStatus();
                });
}

void SunlightHostManager::unpairAllClients()
{
    postApiJson(QStringLiteral("/api/clients/unpair-all"), QByteArrayLiteral("{}"),
                [this](bool, int, const QByteArray&) {
                    refreshStatus();
                });
}

void SunlightHostManager::saveHostApp(int index, const QString& name, const QString& cmd, const QString& workingDir, bool autoDetach)
{
    const QString trimmedName = name.trimmed();
    if (trimmedName.isEmpty()) {
        emit appOperationResult(false, tr("Application name cannot be empty."));
        return;
    }

    QJsonObject payload;
    payload.insert(QStringLiteral("index"), index);
    payload.insert(QStringLiteral("name"), trimmedName);
    payload.insert(QStringLiteral("cmd"), cmd.trimmed());
    payload.insert(QStringLiteral("working-dir"), workingDir.trimmed());
    payload.insert(QStringLiteral("auto-detach"), autoDetach);
    payload.insert(QStringLiteral("output"), QString());

    postApiJson(QStringLiteral("/api/apps"), QJsonDocument(payload).toJson(QJsonDocument::Compact),
                [this, trimmedName](bool ok, int code, const QByteArray& resp) {
                    const QJsonObject obj = QJsonDocument::fromJson(resp).object();
                    const bool accepted = ok && obj.value(QStringLiteral("status")).toBool(true);
                    if (accepted) {
                        emit appOperationResult(true, tr("Saved application '%1'.").arg(trimmedName));
                        refreshStatus();
                    } else {
                        const QString err = obj.value(QStringLiteral("error")).toString(
                            tr("Failed to save application (HTTP %1)").arg(code));
                        emit appOperationResult(false, err);
                    }
                });
}

void SunlightHostManager::deleteHostApp(int index)
{
    if (index < 0) {
        return;
    }
    deleteApiJson(QStringLiteral("/api/apps/%1").arg(index),
                  [this](bool ok, int code, const QByteArray& resp) {
                      const QJsonObject obj = QJsonDocument::fromJson(resp).object();
                      const bool accepted = ok && obj.value(QStringLiteral("status")).toBool(true);
                      if (accepted) {
                          emit appOperationResult(true, tr("Application removed."));
                          refreshStatus();
                      } else {
                          const QString err = obj.value(QStringLiteral("error")).toString(
                              tr("Failed to remove application (HTTP %1)").arg(code));
                          emit appOperationResult(false, err);
                      }
                  });
}

void SunlightHostManager::saveHostConfigAndRestart(const QString& displayName, const QString& encoder, const QString& captureMethod)
{
    setHostDisplayName(displayName);
    setHostEncoder(encoder);
    setHostCaptureMethod(captureMethod);

    m_ResolvedBinaryPath = detectHostBinary();
    if (!hostInstalled()) {
        m_LastError = tr("Sunshine host executable not found.");
        emit statusChanged();
        return;
    }
    if (!ensureManagedConfigAndCreds(m_ResolvedBinaryPath)) {
        emit statusChanged();
        return;
    }
    if (hostRunning()) {
        restartHost();
    }
}
