#pragma once

#include <QNetworkAccessManager>
#include <QObject>
#include <QProcess>
#include <QTimer>
#include <QVariantList>
#include <functional>

class SunlightHostManager : public QObject
{
    Q_OBJECT

    Q_PROPERTY(bool hostInstalled READ hostInstalled NOTIFY statusChanged)
    Q_PROPERTY(bool hostRunning READ hostRunning NOTIFY statusChanged)
    Q_PROPERTY(QString hostStateText READ hostStateText NOTIFY statusChanged)
    Q_PROPERTY(QString hostBinaryPath READ hostBinaryPath WRITE setHostBinaryPath NOTIFY configChanged)
    Q_PROPERTY(int hostBasePort READ hostBasePort WRITE setHostBasePort NOTIFY configChanged)
    Q_PROPERTY(bool autoStartHost READ autoStartHost WRITE setAutoStartHost NOTIFY configChanged)
    Q_PROPERTY(QString webUiUrl READ webUiUrl NOTIFY configChanged)
    Q_PROPERTY(QVariantList pendingPairings READ pendingPairings NOTIFY statusChanged)
    Q_PROPERTY(QVariantList pairedClients READ pairedClients NOTIFY statusChanged)
    Q_PROPERTY(QVariantList apps READ apps NOTIFY statusChanged)
    Q_PROPERTY(QString recentLogs READ recentLogs NOTIFY statusChanged)
    Q_PROPERTY(QString lastError READ lastError NOTIFY statusChanged)

public:
    static SunlightHostManager* instance();

    explicit SunlightHostManager(QObject* parent = nullptr);
    ~SunlightHostManager() override;

    bool hostInstalled() const;
    bool hostRunning() const;
    QString hostStateText() const;
    QString hostBinaryPath() const;
    void setHostBinaryPath(const QString& path);

    int hostBasePort() const;
    void setHostBasePort(int port);

    bool autoStartHost() const;
    void setAutoStartHost(bool enabled);

    QString webUiUrl() const;
    QVariantList pendingPairings() const { return m_PendingPairings; }
    QVariantList pairedClients() const { return m_PairedClients; }
    QVariantList apps() const { return m_Apps; }
    QString recentLogs() const { return m_RecentLogs; }
    QString lastError() const { return m_LastError; }

    Q_INVOKABLE void startHost();
    Q_INVOKABLE void stopHost();
    Q_INVOKABLE void restartHost();
    Q_INVOKABLE void refreshStatus();
    Q_INVOKABLE void submitPin(const QString& pin, const QString& pairingId, const QString& clientName = QString());
    Q_INVOKABLE void unpairClient(const QString& uuid);
    Q_INVOKABLE void unpairAllClients();
    Q_INVOKABLE void openWebUi();
    Q_INVOKABLE void redetectHostBinary();

signals:
    void statusChanged();
    void configChanged();
    void pinResult(bool ok, const QString& message);

private slots:
    void handleProcessStarted();
    void handleProcessFinished(int exitCode, QProcess::ExitStatus exitStatus);
    void handleProcessError(QProcess::ProcessError error);
    void handleAboutToQuit();

private:
    QString detectHostBinary() const;
    QString dataDirPath() const;
    QString configFilePath() const;
    QString ensureApiPassword();
    bool ensureManagedConfigAndCreds(const QString& binPath);
    QNetworkRequest makeApiRequest(const QString& path) const;
    void pollApiJson(const QString& path, std::function<void(bool, const QByteArray&)> cb);
    void postApiJson(const QString& path, const QByteArray& body, std::function<void(bool, int, const QByteArray&)> cb);

    QString m_CustomBinaryPath;
    QString m_ResolvedBinaryPath;
    int m_BasePort = 47989;
    bool m_AutoStart = false;
    QString m_ApiUser = QStringLiteral("sunlight");
    QString m_ApiPassword;
    bool m_CredsProvisioned = false;

    QProcess* m_Process = nullptr;
    QNetworkAccessManager* m_Nam = nullptr;
    QTimer* m_PollTimer = nullptr;

    QVariantList m_PendingPairings;
    QVariantList m_PairedClients;
    QVariantList m_Apps;
    QString m_RecentLogs;
    QString m_LastError;
    bool m_ShuttingDown = false;
};
