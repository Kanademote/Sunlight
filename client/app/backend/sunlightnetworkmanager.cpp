#include "sunlightnetworkmanager.h"
#include "rustdeskapi.h"
#include "sunlighthostmanager.h"

#include <QClipboard>
#include <QCoreApplication>
#include <QDir>
#include <QGuiApplication>
#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>
#include <QMutexLocker>
#include <QSettings>
#include <QStandardPaths>
#include <QThreadPool>
#include <QVariantMap>

namespace {
constexpr const char* NET_SETTINGS_GROUP = "SunlightNetwork";
}

SunlightNetworkManager* SunlightNetworkManager::instance()
{
    static SunlightNetworkManager* s_Instance = new SunlightNetworkManager();
    return s_Instance;
}

QString SunlightNetworkManager::normalizePeerId(const QString& raw)
{
    QString out;
    out.reserve(raw.size());
    for (QChar ch : raw) {
        if (ch.isLetterOrNumber() || ch == QLatin1Char('_') || ch == QLatin1Char('-')) {
            out.append(ch);
        }
    }
    return out;
}

SunlightNetworkManager::SunlightNetworkManager(QObject* parent)
    : QObject(parent),
      m_StatusTimer(new QTimer(this))
{
    loadSettings();
    m_LastEffectiveApiServer = effectiveApiServer();
    recreateContext();

    m_StatusTimer->setInterval(2000);
    connect(m_StatusTimer, &QTimer::timeout, this, &SunlightNetworkManager::pollRuntimeStatus);
    m_StatusTimer->start();

    if (m_HostPublishEnabled) {
        startHostPublishing();
    }
}

SunlightNetworkManager::~SunlightNetworkManager()
{
    std::shared_ptr<SunlightNetContext> oldCtx;
    {
        QMutexLocker locker(&m_FfiMutex);
        m_ActiveTunnels.clear();
        oldCtx = std::move(m_Ctx);
    }
}

QString SunlightNetworkManager::identityFilePath() const
{
    QString base = QStandardPaths::writableLocation(QStandardPaths::AppLocalDataLocation);
    if (base.isEmpty()) {
        base = QDir::homePath() + QStringLiteral("/.sunlight");
    }
    QDir().mkpath(base);
    return QDir(base).filePath(QStringLiteral("sunlight_identity.json"));
}

void SunlightNetworkManager::loadSettings()
{
    QSettings settings;
    settings.beginGroup(NET_SETTINGS_GROUP);
    m_RendezvousServer = settings.value("rendezvousServer", QStringLiteral("127.0.0.1:21116")).toString();
    m_RelayServer = settings.value("relayServer").toString();
    m_ApiServer = settings.value("apiServer").toString();
    m_ServerPublicKey = settings.value("serverPublicKey").toString();
    m_EnableTcpP2p = settings.value("enableTcpP2p", true).toBool();
    m_ForceRelay = settings.value("forceRelay", false).toBool();
    m_HostPublishEnabled = settings.value("hostPublishEnabled", false).toBool();
    settings.endGroup();
}

void SunlightNetworkManager::saveSettings()
{
    QSettings settings;
    settings.beginGroup(NET_SETTINGS_GROUP);
    settings.setValue("rendezvousServer", m_RendezvousServer);
    settings.setValue("relayServer", m_RelayServer);
    settings.setValue("apiServer", m_ApiServer);
    settings.setValue("serverPublicKey", m_ServerPublicKey);
    settings.setValue("enableTcpP2p", m_EnableTcpP2p);
    settings.setValue("forceRelay", m_ForceRelay);
    settings.setValue("hostPublishEnabled", m_HostPublishEnabled);
    settings.endGroup();
}

QString SunlightNetworkManager::computeEffectiveApiServer(const QString& apiServer, const QString& rendezvousServer)
{
    QString api = apiServer.trimmed();
    while (api.endsWith(QLatin1Char('/'))) {
        api.chop(1);
    }
    if (!api.isEmpty()) {
        if (api.startsWith(QStringLiteral("https://"), Qt::CaseInsensitive) &&
            api.endsWith(QStringLiteral(":21114"))) {
            api.chop(6);
        }
        return api;
    }

    QString rz = rendezvousServer.trimmed();
    while (rz.endsWith(QLatin1Char('/'))) {
        rz.chop(1);
    }
    if (rz.isEmpty() ||
        rz == QStringLiteral("127.0.0.1") ||
        rz == QStringLiteral("127.0.0.1:21116") ||
        rz.compare(QStringLiteral("localhost"), Qt::CaseInsensitive) == 0 ||
        rz.compare(QStringLiteral("localhost:21116"), Qt::CaseInsensitive) == 0) {
        return QString();
    }

    QString host = rz;
    int port = 21116;
    if (rz.startsWith(QLatin1Char('['))) {
        const int closeIdx = rz.indexOf(QLatin1Char(']'));
        if (closeIdx > 1) {
            host = rz.left(closeIdx + 1);
            if (closeIdx + 1 < rz.size() && rz.at(closeIdx + 1) == QLatin1Char(':')) {
                bool ok = false;
                const int parsed = rz.mid(closeIdx + 2).toInt(&ok);
                if (ok && parsed > 0) {
                    port = parsed;
                }
            }
        }
    } else {
        const int firstColon = rz.indexOf(QLatin1Char(':'));
        const int lastColon = rz.lastIndexOf(QLatin1Char(':'));
        if (lastColon > 0 && firstColon == lastColon) {
            bool ok = false;
            const int parsed = rz.mid(lastColon + 1).toInt(&ok);
            if (ok && parsed > 0) {
                host = rz.left(lastColon).trimmed();
                port = parsed;
            }
        } else if (rz.contains(QLatin1Char(':'))) {
            host = QLatin1Char('[') + rz + QLatin1Char(']');
        }
    }

    if (host.isEmpty()) {
        return QString();
    }
    const int apiPort = qMax(1, port - 2);
    return QStringLiteral("http://%1:%2").arg(host).arg(apiPort);
}

QString SunlightNetworkManager::effectiveApiServer() const
{
    return computeEffectiveApiServer(m_ApiServer, m_RendezvousServer);
}

bool SunlightNetworkManager::isLikelyAuthError(const QString& errorMessage)
{
    const QString lower = errorMessage.toLower();
    return lower.contains(QStringLiteral("not login")) ||
           lower.contains(QStringLiteral("login")) ||
           lower.contains(QStringLiteral("unauth")) ||
           lower.contains(QStringLiteral("token")) ||
           lower.contains(QStringLiteral("forbidden")) ||
           lower.contains(QStringLiteral("permission")) ||
           lower.contains(QStringLiteral("not allowed")) ||
           lower.contains(QStringLiteral("restricted")) ||
           errorMessage.contains(QStringLiteral("未登录")) ||
           errorMessage.contains(QStringLiteral("登录"));
}

void SunlightNetworkManager::recreateContext()
{
    QJsonObject cfg;
    cfg.insert(QStringLiteral("identity_path"), identityFilePath());
    cfg.insert(QStringLiteral("rendezvous_server"), m_RendezvousServer);
    cfg.insert(QStringLiteral("nat_test_port"), 0);
    if (!m_RelayServer.trimmed().isEmpty()) {
        cfg.insert(QStringLiteral("relay_server"), m_RelayServer.trimmed());
    }
    if (!m_ServerPublicKey.trimmed().isEmpty()) {
        cfg.insert(QStringLiteral("server_public_key"), m_ServerPublicKey.trimmed());
    }
    cfg.insert(QStringLiteral("enable_tcp_p2p"), m_EnableTcpP2p);
    cfg.insert(QStringLiteral("force_relay"), m_ForceRelay);

    const QByteArray cfgBytes = QJsonDocument(cfg).toJson(QJsonDocument::Compact);

    std::shared_ptr<SunlightNetContext> oldCtx;
    QStringList closedPeers;
    {
        QMutexLocker locker(&m_FfiMutex);
        closedPeers = m_ActiveTunnels.keys();
        m_ActiveTunnels.clear();
        oldCtx = std::move(m_Ctx);

        SunlightNetContext* rawCtx = sunlight_net_create(cfgBytes.constData());
        if (!rawCtx) {
            m_LastError = tr("Failed to initialize sunlight_net runtime");
        } else {
            m_Ctx = std::shared_ptr<SunlightNetContext>(rawCtx, [](SunlightNetContext* p) {
                if (p) {
                    sunlight_net_destroy(p);
                }
            });
            char buf[4096];
            if (sunlight_net_get_identity(m_Ctx.get(), buf, sizeof(buf)) == 0) {
                const QJsonObject idObj = QJsonDocument::fromJson(QByteArray(buf)).object();
                m_PeerIdRaw = idObj.value(QStringLiteral("id")).toString();
                m_PeerIdFormatted = idObj.value(QStringLiteral("formatted_id")).toString();
                m_DeviceUuidB64 = idObj.value(QStringLiteral("uuid_b64")).toString();
                m_PublicKey = idObj.value(QStringLiteral("public_key")).toString();
            }
            m_LastError.clear();
        }
        m_HostPublished = false;
        m_RendezvousConnected = false;
        m_IncomingPeerCount = 0;
    }
    // Destruction of oldCtx happens cleanly outside m_FfiMutex
    for (const QString& peer : closedPeers) {
        emit tunnelClosed(peer);
    }
    emit identityChanged();
    emit statusChanged();
}

void SunlightNetworkManager::setRendezvousServer(const QString& server)
{
    QString trimmed = server.trimmed();
    if (m_RendezvousServer == trimmed) return;
    m_RendezvousServer = trimmed;
    saveSettings();
    emit configChanged();
}

void SunlightNetworkManager::setRelayServer(const QString& server)
{
    QString trimmed = server.trimmed();
    if (m_RelayServer == trimmed) return;
    m_RelayServer = trimmed;
    saveSettings();
    emit configChanged();
}

void SunlightNetworkManager::setApiServer(const QString& server)
{
    QString trimmed = server.trimmed();
    while (trimmed.endsWith(QLatin1Char('/'))) {
        trimmed.chop(1);
    }
    if (m_ApiServer == trimmed) return;
    m_ApiServer = trimmed;
    saveSettings();
    emit configChanged();
}

void SunlightNetworkManager::setServerPublicKey(const QString& key)
{
    QString trimmed = key.trimmed();
    if (m_ServerPublicKey == trimmed) return;
    m_ServerPublicKey = trimmed;
    saveSettings();
    emit configChanged();
}

void SunlightNetworkManager::setEnableTcpP2p(bool enabled)
{
    if (m_EnableTcpP2p == enabled) return;
    m_EnableTcpP2p = enabled;
    saveSettings();
    emit configChanged();
}

void SunlightNetworkManager::setForceRelay(bool enabled)
{
    if (m_ForceRelay == enabled) return;
    m_ForceRelay = enabled;
    saveSettings();
    emit configChanged();
}

void SunlightNetworkManager::setHostPublishEnabled(bool enabled)
{
    if (m_HostPublishEnabled == enabled) return;
    m_HostPublishEnabled = enabled;
    saveSettings();
    emit configChanged();

    if (m_HostPublishEnabled) {
        startHostPublishing();
    } else {
        stopHostPublishing();
    }
}

void SunlightNetworkManager::applyConfigAndRestart()
{
    const QString oldApi = m_LastEffectiveApiServer;
    const QString newApi = effectiveApiServer();
    saveSettings();
    recreateContext();
    if (m_HostPublishEnabled) {
        startHostPublishing();
    }
    m_LastEffectiveApiServer = newApi;
    if (oldApi != newApi) {
        emit effectiveApiServerChanged(oldApi, newApi);
    }
}

QVariantMap SunlightNetworkManager::copyRustDeskServerConfigToClipboard()
{
    QVariantMap res;
    QJsonObject payload;
    payload.insert(QStringLiteral("host"), m_RendezvousServer.trimmed());
    payload.insert(QStringLiteral("relay"), m_RelayServer.trimmed());
    payload.insert(QStringLiteral("api"), m_ApiServer.trimmed());
    payload.insert(QStringLiteral("key"), m_ServerPublicKey.trimmed());

    const QByteArray jsonBytes = QJsonDocument(payload).toJson(QJsonDocument::Compact);
    char outBuf[4096];
    if (sunlight_net_encode_server_config(jsonBytes.constData(), outBuf, sizeof(outBuf)) != 0) {
        res.insert(QStringLiteral("ok"), false);
        res.insert(QStringLiteral("message"), tr("Failed to encode RustDesk server configuration."));
        return res;
    }

    const QString encoded = QString::fromUtf8(outBuf);
    if (QClipboard* cb = QGuiApplication::clipboard()) {
        cb->setText(encoded);
    }
    res.insert(QStringLiteral("ok"), true);
    res.insert(QStringLiteral("encoded"), encoded);
    res.insert(QStringLiteral("message"), tr("Copied RustDesk server configuration string to clipboard."));
    return res;
}

QVariantMap SunlightNetworkManager::importRustDeskServerConfigFromClipboard()
{
    QVariantMap res;
    QClipboard* cb = QGuiApplication::clipboard();
    const QString text = cb ? cb->text().trimmed() : QString();
    if (text.isEmpty()) {
        res.insert(QStringLiteral("ok"), false);
        res.insert(QStringLiteral("message"), tr("Clipboard is empty."));
        return res;
    }

    const QByteArray inBytes = text.toUtf8();
    char outJson[4096];
    if (sunlight_net_decode_server_config(inBytes.constData(), outJson, sizeof(outJson)) != 0) {
        res.insert(QStringLiteral("ok"), false);
        res.insert(QStringLiteral("message"), tr("Clipboard text is not a valid RustDesk server configuration."));
        return res;
    }

    const QJsonObject obj = QJsonDocument::fromJson(QByteArray(outJson)).object();
    const QString host = obj.value(QStringLiteral("host")).toString().trimmed();
    const QString relay = obj.value(QStringLiteral("relay")).toString().trimmed();
    const QString api = obj.value(QStringLiteral("api")).toString().trimmed();
    const QString key = obj.value(QStringLiteral("key")).toString().trimmed();

    if (host.isEmpty()) {
        res.insert(QStringLiteral("ok"), false);
        res.insert(QStringLiteral("message"), tr("Imported configuration has an empty ID Server."));
        return res;
    }
    if (!api.isEmpty() &&
        !api.startsWith(QStringLiteral("http://"), Qt::CaseInsensitive) &&
        !api.startsWith(QStringLiteral("https://"), Qt::CaseInsensitive)) {
        res.insert(QStringLiteral("ok"), false);
        res.insert(QStringLiteral("message"), tr("API Server URL must start with http:// or https://."));
        return res;
    }

    m_RendezvousServer = host;
    m_RelayServer = relay;
    m_ApiServer = api;
    m_ServerPublicKey = key;
    saveSettings();
    emit configChanged();
    applyConfigAndRestart();

    res.insert(QStringLiteral("ok"), true);
    res.insert(QStringLiteral("message"), tr("Imported RustDesk server config (ID Server: %1).").arg(host));
    return res;
}

void SunlightNetworkManager::queryOnlineStatesAsync(const QStringList& peerIds)
{
    if (peerIds.isEmpty()) {
        return;
    }
    QJsonArray arr;
    for (const QString& p : peerIds) {
        const QString norm = normalizePeerId(p);
        if (!norm.isEmpty()) {
            arr.append(norm);
        }
    }
    if (arr.isEmpty()) {
        return;
    }
    const QByteArray payload = QJsonDocument(arr).toJson(QJsonDocument::Compact);

    QThreadPool::globalInstance()->start([this, payload]() {
        std::shared_ptr<SunlightNetContext> ctx;
        {
            QMutexLocker locker(&m_FfiMutex);
            ctx = m_Ctx;
        }
        if (!ctx) {
            return;
        }
        char buf[16384];
        if (sunlight_net_query_online_states(ctx.get(), payload.constData(), buf, sizeof(buf)) != 0) {
            return;
        }
        const QJsonObject obj = QJsonDocument::fromJson(QByteArray(buf)).object();
        QVariantMap map;
        for (const QJsonValue& v : obj.value(QStringLiteral("online")).toArray()) {
            map.insert(v.toString(), true);
        }
        for (const QJsonValue& v : obj.value(QStringLiteral("offline")).toArray()) {
            map.insert(v.toString(), false);
        }
        if (!map.isEmpty()) {
            QMetaObject::invokeMethod(this, [this, map]() {
                emit onlineStatesUpdated(map);
            }, Qt::QueuedConnection);
        }
    });
}

void SunlightNetworkManager::probeNatAsync()
{
    QThreadPool::globalInstance()->start([this]() {
        QString nat = QStringLiteral("unknown");
        QString err;
        std::shared_ptr<SunlightNetContext> ctx;
        {
            QMutexLocker locker(&m_FfiMutex);
            ctx = m_Ctx;
        }
        if (ctx) {
            char buf[1024];
            if (sunlight_net_probe_nat(ctx.get(), buf, sizeof(buf)) == 0) {
                const QJsonObject obj = QJsonDocument::fromJson(QByteArray(buf)).object();
                nat = obj.value(QStringLiteral("nat_type")).toString(QStringLiteral("unknown"));
            } else {
                err = QString::fromUtf8(sunlight_net_last_error(ctx.get()));
            }
        }
        QMetaObject::invokeMethod(this, [this, nat, err]() {
            m_NatType = nat;
            if (!err.isEmpty()) {
                m_LastError = err;
            }
            emit statusChanged();
        }, Qt::QueuedConnection);
    });
}

void SunlightNetworkManager::startHostPublishing()
{
    QJsonObject hostCfg;
    hostCfg.insert(QStringLiteral("target_host"), QStringLiteral("127.0.0.1"));
    hostCfg.insert(QStringLiteral("target_base_port"), SunlightHostManager::instance()->hostBasePort());
    const QByteArray bytes = QJsonDocument(hostCfg).toJson(QJsonDocument::Compact);

    QMutexLocker locker(&m_FfiMutex);
    if (!m_Ctx) {
        return;
    }
    if (sunlight_net_host_start(m_Ctx.get(), bytes.constData()) == 0) {
        m_HostPublished = true;
        m_LastError.clear();
    } else {
        m_HostPublished = false;
        m_LastError = QString::fromUtf8(sunlight_net_last_error(m_Ctx.get()));
    }
    locker.unlock();
    emit statusChanged();
}

void SunlightNetworkManager::stopHostPublishing()
{
    QMutexLocker locker(&m_FfiMutex);
    if (m_Ctx) {
        sunlight_net_host_stop(m_Ctx.get());
    }
    m_HostPublished = false;
    m_RendezvousConnected = false;
    m_IncomingPeerCount = 0;
    locker.unlock();
    emit statusChanged();
}

bool SunlightNetworkManager::connectPeerBlocking(const QString& peerId, SunlightTunnelEndpoint* outEndpoint, QString* outError)
{
    const QString norm = normalizePeerId(peerId);
    if (norm.isEmpty()) {
        if (outError) *outError = tr("Invalid Peer ID");
        return false;
    }

    QJsonObject req;
    req.insert(QStringLiteral("peer_id"), norm);
    const QString tok = RustDeskApiManager::instance()->accessToken();
    if (!tok.isEmpty()) {
        req.insert(QStringLiteral("token"), tok);
    }
    req.insert(QStringLiteral("ephemeral"), true);
    const QByteArray reqBytes = QJsonDocument(req).toJson(QJsonDocument::Compact);

    std::shared_ptr<SunlightNetContext> ctx;
    {
        QMutexLocker locker(&m_FfiMutex);
        if (m_ActiveTunnels.contains(norm) && m_ActiveTunnels[norm].active) {
            if (outEndpoint) *outEndpoint = m_ActiveTunnels[norm];
            return true;
        }
        ctx = m_Ctx;
    }
    if (!ctx) {
        if (outError) *outError = tr("Network context not initialized");
        return false;
    }

    char buf[4096];
    const int rc = sunlight_net_client_connect(ctx.get(), reqBytes.constData(), buf, sizeof(buf));
    if (rc != 0) {
        const QString err = QString::fromUtf8(sunlight_net_last_error(ctx.get()));
        const bool mayNeedLogin = isLikelyAuthError(err);
        if (outError) *outError = err;
        QMetaObject::invokeMethod(this, [this, norm, err, mayNeedLogin]() {
            m_LastError = err;
            emit statusChanged();
            emit peerConnectionError(norm, err, mayNeedLogin);
        }, Qt::QueuedConnection);
        return false;
    }

    const QJsonObject obj = QJsonDocument::fromJson(QByteArray(buf)).object();
    SunlightTunnelEndpoint ep;
    ep.active = true;
    ep.tunnelId = static_cast<quint64>(obj.value(QStringLiteral("tunnel_id")).toDouble(0));
    ep.peerId = norm;
    ep.bindIp = obj.value(QStringLiteral("bind_ip")).toString(QStringLiteral("127.0.0.1"));
    ep.httpPort = static_cast<quint16>(obj.value(QStringLiteral("http_port")).toInt(0));
    ep.httpsPort = static_cast<quint16>(obj.value(QStringLiteral("https_port")).toInt(0));
    ep.rtspPort = static_cast<quint16>(obj.value(QStringLiteral("rtsp_port")).toInt(0));
    ep.videoPort = static_cast<quint16>(obj.value(QStringLiteral("video_port")).toInt(0));
    ep.controlPort = static_cast<quint16>(obj.value(QStringLiteral("control_port")).toInt(0));
    ep.audioPort = static_cast<quint16>(obj.value(QStringLiteral("audio_port")).toInt(0));
    ep.transportMode = obj.value(QStringLiteral("transport_mode")).toString();
    ep.rttMs = obj.value(QStringLiteral("rtt_ms")).toInt(0);

    {
        QMutexLocker locker(&m_FfiMutex);
        if (ctx != m_Ctx) {
            locker.unlock();
            if (ep.tunnelId != 0) {
                sunlight_net_client_disconnect(ctx.get(), ep.tunnelId);
            }
            if (outError) *outError = tr("Network configuration changed during connection");
            return false;
        }
        m_ActiveTunnels.insert(norm, ep);
    }
    if (outEndpoint) {
        *outEndpoint = ep;
    }
    return true;
}

void SunlightNetworkManager::disconnectPeer(const QString& peerId)
{
    const QString norm = normalizePeerId(peerId);
    SunlightTunnelEndpoint removed;
    std::shared_ptr<SunlightNetContext> ctx;
    {
        QMutexLocker locker(&m_FfiMutex);
        if (!m_ActiveTunnels.contains(norm)) {
            return;
        }
        removed = m_ActiveTunnels.take(norm);
        ctx = m_Ctx;
    }
    if (ctx && removed.tunnelId != 0) {
        sunlight_net_client_disconnect(ctx.get(), removed.tunnelId);
    }
}

void SunlightNetworkManager::invalidateTunnel(const QString& peerId)
{
    const QString norm = normalizePeerId(peerId);
    SunlightTunnelEndpoint removed;
    std::shared_ptr<SunlightNetContext> ctx;
    {
        QMutexLocker locker(&m_FfiMutex);
        if (!m_ActiveTunnels.contains(norm)) {
            return;
        }
        removed = m_ActiveTunnels.take(norm);
        ctx = m_Ctx;
    }
    if (ctx && removed.tunnelId != 0) {
        sunlight_net_client_disconnect(ctx.get(), removed.tunnelId);
    }
    emit tunnelClosed(norm);
}

SunlightTunnelEndpoint SunlightNetworkManager::getTunnelForPeer(const QString& peerId) const
{
    const QString norm = normalizePeerId(peerId);
    QMutexLocker locker(&m_FfiMutex);
    return m_ActiveTunnels.value(norm);
}

void SunlightNetworkManager::pollRuntimeStatus()
{
    QStringList closedPeers;
    std::shared_ptr<SunlightNetContext> ctx;
    bool statusChangedFlag = false;
    QList<QPair<QString, SunlightTunnelEndpoint>> updatedTunnels;

    {
        QMutexLocker locker(&m_FfiMutex);
        if (!m_Ctx) {
            return;
        }
        ctx = m_Ctx;

        char buf[2048];
        if (sunlight_net_host_status(ctx.get(), buf, sizeof(buf)) == 0) {
            const QJsonObject st = QJsonDocument::fromJson(QByteArray(buf)).object();
            const bool running = st.value(QStringLiteral("running")).toBool(false);
            const bool rz = st.value(QStringLiteral("rendezvous_connected")).toBool(false);
            const QString nat = st.value(QStringLiteral("nat_type")).toString(QStringLiteral("unknown"));
            const int peers = st.value(QStringLiteral("active_peers")).toInt(0);

            statusChangedFlag = (running != m_HostPublished) ||
                                (rz != m_RendezvousConnected) ||
                                (nat != m_NatType && nat != QStringLiteral("unknown")) ||
                                (peers != m_IncomingPeerCount);
            m_HostPublished = running;
            m_RendezvousConnected = rz;
            if (nat != QStringLiteral("unknown")) {
                m_NatType = nat;
            }
            m_IncomingPeerCount = peers;
        }

        const QList<QString> keys = m_ActiveTunnels.keys();
        for (const QString& k : keys) {
            SunlightTunnelEndpoint ep = m_ActiveTunnels.value(k);
            if (ep.tunnelId == 0) {
                continue;
            }
            if (sunlight_net_client_stats(ctx.get(), ep.tunnelId, buf, sizeof(buf)) == 0) {
                const QJsonObject st = QJsonDocument::fromJson(QByteArray(buf)).object();
                if (st.value(QStringLiteral("closed")).toBool(false)) {
                    m_ActiveTunnels.remove(k);
                    closedPeers.append(k);
                    sunlight_net_client_disconnect(ctx.get(), ep.tunnelId);
                } else {
                    ep.rttMs = st.value(QStringLiteral("rtt_ms")).toInt(ep.rttMs);
                    ep.transportMode = st.value(QStringLiteral("transport_mode")).toString(ep.transportMode);
                    m_ActiveTunnels[k] = ep;
                    updatedTunnels.append(qMakePair(k, ep));
                }
            } else {
                m_ActiveTunnels.remove(k);
                closedPeers.append(k);
            }
        }
    }

    if (statusChangedFlag) {
        emit statusChanged();
    }
    for (const auto& pair : updatedTunnels) {
        emit tunnelStatsUpdated(pair.first, pair.second);
    }
    for (const QString& k : closedPeers) {
        emit tunnelClosed(k);
    }
}
