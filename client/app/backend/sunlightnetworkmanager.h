#pragma once

#include <QMap>
#include <QMutex>
#include <QObject>
#include <QStringList>
#include <QTimer>
#include <QVariant>
#include <QVariantList>
#include <QVariantMap>
#include <memory>

extern "C" {
#include "sunlight_net.h"
}

struct SunlightTunnelEndpoint
{
    bool active = false;
    quint64 tunnelId = 0;
    QString peerId;
    QString bindIp = QStringLiteral("127.0.0.1");
    quint16 httpPort = 0;
    quint16 httpsPort = 0;
    quint16 rtspPort = 0;
    quint16 videoPort = 0;
    quint16 controlPort = 0;
    quint16 audioPort = 0;
    QString transportMode;
    int rttMs = 0;

    bool operator==(const SunlightTunnelEndpoint& other) const
    {
        return active == other.active &&
               tunnelId == other.tunnelId &&
               peerId == other.peerId &&
               httpPort == other.httpPort &&
               httpsPort == other.httpsPort &&
               rtspPort == other.rtspPort &&
               videoPort == other.videoPort &&
               controlPort == other.controlPort &&
               audioPort == other.audioPort &&
               transportMode == other.transportMode;
    }

    bool operator!=(const SunlightTunnelEndpoint& other) const
    {
        return !(*this == other);
    }
};

class SunlightNetworkManager : public QObject
{
    Q_OBJECT

    Q_PROPERTY(QString peerId READ peerId NOTIFY identityChanged)
    Q_PROPERTY(QString peerIdRaw READ peerIdRaw NOTIFY identityChanged)
    Q_PROPERTY(QString deviceUuidB64 READ deviceUuidB64 NOTIFY identityChanged)
    Q_PROPERTY(QString publicKey READ publicKey NOTIFY identityChanged)
    Q_PROPERTY(QString natType READ natType NOTIFY statusChanged)
    Q_PROPERTY(bool hostPublished READ hostPublished NOTIFY statusChanged)
    Q_PROPERTY(bool rendezvousConnected READ rendezvousConnected NOTIFY statusChanged)
    Q_PROPERTY(int incomingPeerCount READ incomingPeerCount NOTIFY statusChanged)
    Q_PROPERTY(QString lastError READ lastError NOTIFY statusChanged)

    Q_PROPERTY(QString rendezvousServer READ rendezvousServer WRITE setRendezvousServer NOTIFY configChanged)
    Q_PROPERTY(QString relayServer READ relayServer WRITE setRelayServer NOTIFY configChanged)
    Q_PROPERTY(QString apiServer READ apiServer WRITE setApiServer NOTIFY configChanged)
    Q_PROPERTY(QString effectiveApiServer READ effectiveApiServer NOTIFY configChanged)
    Q_PROPERTY(QString serverPublicKey READ serverPublicKey WRITE setServerPublicKey NOTIFY configChanged)
    Q_PROPERTY(bool enableTcpP2p READ enableTcpP2p WRITE setEnableTcpP2p NOTIFY configChanged)
    Q_PROPERTY(bool forceRelay READ forceRelay WRITE setForceRelay NOTIFY configChanged)
    Q_PROPERTY(bool hostPublishEnabled READ hostPublishEnabled WRITE setHostPublishEnabled NOTIFY configChanged)

public:
    static SunlightNetworkManager* instance();
    static QString normalizePeerId(const QString& raw);
    static bool isLikelyAuthError(const QString& errorMessage);
    static QString computeEffectiveApiServer(const QString& apiServer, const QString& rendezvousServer);

    explicit SunlightNetworkManager(QObject* parent = nullptr);
    ~SunlightNetworkManager() override;

    QString peerId() const { return m_PeerIdFormatted; }
    QString peerIdRaw() const { return m_PeerIdRaw; }
    QString deviceUuidB64() const { return m_DeviceUuidB64; }
    QString publicKey() const { return m_PublicKey; }
    QString natType() const { return m_NatType; }
    bool hostPublished() const { return m_HostPublished; }
    bool rendezvousConnected() const { return m_RendezvousConnected; }
    int incomingPeerCount() const { return m_IncomingPeerCount; }
    QString lastError() const { return m_LastError; }

    QString rendezvousServer() const { return m_RendezvousServer; }
    void setRendezvousServer(const QString& server);

    QString relayServer() const { return m_RelayServer; }
    void setRelayServer(const QString& server);

    QString apiServer() const { return m_ApiServer; }
    void setApiServer(const QString& server);
    QString effectiveApiServer() const;

    QString serverPublicKey() const { return m_ServerPublicKey; }
    void setServerPublicKey(const QString& key);

    bool enableTcpP2p() const { return m_EnableTcpP2p; }
    void setEnableTcpP2p(bool enabled);

    bool forceRelay() const { return m_ForceRelay; }
    void setForceRelay(bool enabled);

    bool hostPublishEnabled() const { return m_HostPublishEnabled; }
    void setHostPublishEnabled(bool enabled);

    Q_INVOKABLE void applyConfigAndRestart();
    Q_INVOKABLE void probeNatAsync();
    Q_INVOKABLE void startHostPublishing();
    Q_INVOKABLE void stopHostPublishing();
    Q_INVOKABLE QVariantMap copyRustDeskServerConfigToClipboard();
    Q_INVOKABLE QVariantMap importRustDeskServerConfigFromClipboard();
    Q_INVOKABLE void queryOnlineStatesAsync(const QStringList& peerIds);

    // Thread-safe synchronous API for ComputerManager / PcMonitorThread workers
    bool connectPeerBlocking(const QString& peerId, SunlightTunnelEndpoint* outEndpoint, QString* outError = nullptr);
    void disconnectPeer(const QString& peerId);
    void invalidateTunnel(const QString& peerId);
    SunlightTunnelEndpoint getTunnelForPeer(const QString& peerId) const;

signals:
    void identityChanged();
    void configChanged();
    void statusChanged();
    void tunnelStatsUpdated(const QString& peerId, const SunlightTunnelEndpoint& endpoint);
    void tunnelClosed(const QString& peerId);
    void peerConnectionError(const QString& peerId, const QString& errorMessage, bool mayNeedLogin);
    void onlineStatesUpdated(const QVariantMap& onlineMap);
    void effectiveApiServerChanged(const QString& oldApi, const QString& newApi);

private slots:
    void pollRuntimeStatus();

private:
    void loadSettings();
    void saveSettings();
    void recreateContext();
    QString identityFilePath() const;

    mutable QMutex m_FfiMutex;
    std::shared_ptr<SunlightNetContext> m_Ctx;

    QString m_RendezvousServer = QStringLiteral("127.0.0.1:21116");
    QString m_RelayServer;
    QString m_ApiServer;
    QString m_LastEffectiveApiServer;
    QString m_ServerPublicKey;
    bool m_EnableTcpP2p = true;
    bool m_ForceRelay = false;
    bool m_HostPublishEnabled = false;

    QString m_PeerIdRaw;
    QString m_PeerIdFormatted;
    QString m_DeviceUuidB64;
    QString m_PublicKey;
    QString m_NatType = QStringLiteral("unknown");
    bool m_HostPublished = false;
    bool m_RendezvousConnected = false;
    int m_IncomingPeerCount = 0;
    QString m_LastError;

    QMap<QString, SunlightTunnelEndpoint> m_ActiveTunnels;
    QTimer* m_StatusTimer = nullptr;
};
