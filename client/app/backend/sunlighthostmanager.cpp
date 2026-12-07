#include "sunlighthostmanager.h"

#include <QCoreApplication>
#include <QDesktopServices>
#include <QDir>
#include <QFile>
#include <QFileInfo>
#include <QHostInfo>
#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>
#include <QNetworkReply>
#include <QNetworkRequest>
#include <QRandomGenerator>
#include <QSettings>
#include <QSslError>
#include <QStandardPaths>
#include <QTextStream>
#include <QUrl>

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
    m_AutoStart = settings.value("autoStart", false).toBool();
    m_ApiPassword = settings.value("apiPassword").toString();
    m_CredsProvisioned = settings.value("credsProvisioned", false).toBool();
    settings.endGroup();

    m_ResolvedBinaryPath = detectHostBinary();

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

    if (QCoreApplication::instance()) {
        connect(QCoreApplication::instance(), &QCoreApplication::aboutToQuit,
                this, &SunlightHostManager::handleAboutToQuit);
    }

    if (m_AutoStart && hostInstalled()) {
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
    return m_Process && m_Process->state() == QProcess::Running;
}

QString SunlightHostManager::hostStateText() const
{
    if (!hostInstalled()) {
        return tr("Host Binary Not Found");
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
    settings.setValue("apiPassword", m_ApiPassword);
    settings.endGroup();
    return m_ApiPassword;
}

bool SunlightHostManager::ensureManagedConfigAndCreds(const QString& binPath)
{
    const QString hostDir = dataDirPath();
    const QString confPath = configFilePath();
    const QString statePath = QDir(hostDir).filePath(QStringLiteral("sunshine_state.json"));
    const QString logPath = QDir(hostDir).filePath(QStringLiteral("sunshine.log"));

    QFile file(confPath);
    if (!file.open(QIODevice::WriteOnly | QIODevice::Truncate | QIODevice::Text)) {
        m_LastError = tr("Failed to write Sunshine config at %1").arg(confPath);
        return false;
    }
    QTextStream out(&file);
    out << "system_tray = disabled\n";
    out << "port = " << m_BasePort << "\n";
    out << "origin_web_ui_allowed = pc\n";
    out << "sunshine_name = " << QHostInfo::localHostName() << "\n";
    out << "file_state = " << QDir::toNativeSeparators(statePath) << "\n";
    out << "credentials_file = " << QDir::toNativeSeparators(statePath) << "\n";
    out << "log_path = " << QDir::toNativeSeparators(logPath) << "\n";
    file.close();

    const QString pass = ensureApiPassword();
    if (!m_CredsProvisioned || !QFileInfo::exists(statePath)) {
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
    emit configChanged();
    emit statusChanged();
}

void SunlightHostManager::startHost()
{
    m_ResolvedBinaryPath = detectHostBinary();
    if (!hostInstalled()) {
        m_LastError = tr("Sunshine host executable not found. Place it in host/sunshine.exe or configure its path.");
        emit statusChanged();
        return;
    }
    if (m_Process->state() != QProcess::NotRunning) {
        return;
    }
    m_LastError.clear();
    if (!ensureManagedConfigAndCreds(m_ResolvedBinaryPath)) {
        emit statusChanged();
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
    if (!m_Process || m_Process->state() == QProcess::NotRunning) {
        return;
    }
    m_ShuttingDown = true;
    m_Process->terminate();
    if (!m_Process->waitForFinished(3500)) {
        m_Process->kill();
        m_Process->waitForFinished(2000);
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
    if (m_Process && m_Process->state() != QProcess::NotRunning) {
        stopHost();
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

void SunlightHostManager::refreshStatus()
{
    if (!hostRunning()) {
        return;
    }

    pollApiJson(QStringLiteral("/api/pin"), [this](bool ok, const QByteArray& body) {
        if (!ok) {
            return;
        }
        const QJsonObject obj = QJsonDocument::fromJson(body).object();
        QVariantList list;
        const QJsonArray arr = obj.value(QStringLiteral("pairings")).toArray();
        for (const QJsonValue& v : arr) {
            list.append(v.toObject().toVariantMap());
        }
        m_PendingPairings = list;
        emit statusChanged();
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

void SunlightHostManager::unpairClient(const QString& uuid)
{
    QJsonObject payload;
    payload.insert(QStringLiteral("uuid"), uuid);
    postApiJson(QStringLiteral("/api/clients/unpair"), QJsonDocument(payload).toJson(QJsonDocument::Compact),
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

void SunlightHostManager::openWebUi()
{
    QDesktopServices::openUrl(QUrl(webUiUrl()));
}
