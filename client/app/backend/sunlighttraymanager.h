#pragma once

#include <QAction>
#include <QMenu>
#include <QObject>
#include <QSystemTrayIcon>
#include <QWindow>

class SunlightTrayManager : public QObject
{
    Q_OBJECT

    Q_PROPERTY(bool trayAvailable READ trayAvailable CONSTANT)
    Q_PROPERTY(bool minimizeToTray READ minimizeToTray WRITE setMinimizeToTray NOTIFY settingsChanged)
    Q_PROPERTY(bool startMinimized READ startMinimized WRITE setStartMinimized NOTIFY settingsChanged)
    Q_PROPERTY(bool launchAtWindowsStartup READ launchAtWindowsStartup WRITE setLaunchAtWindowsStartup NOTIFY settingsChanged)
    Q_PROPERTY(bool startMinimizedRequested READ startMinimizedRequested CONSTANT)

public:
    static SunlightTrayManager* instance();

    explicit SunlightTrayManager(QObject* parent = nullptr);
    ~SunlightTrayManager() override;

    bool trayAvailable() const;
    bool minimizeToTray() const { return m_MinimizeToTray; }
    void setMinimizeToTray(bool enabled);

    bool startMinimized() const { return m_StartMinimized; }
    void setStartMinimized(bool enabled);

    bool launchAtWindowsStartup() const;
    void setLaunchAtWindowsStartup(bool enabled);

    bool startMinimizedRequested() const { return trayAvailable() && (m_StartMinimized || m_CliStartMinimized); }
    void setCliStartMinimized(bool cliStartMinimized);

    Q_INVOKABLE void initialize(QWindow* mainWindow, bool cliStartMinimized);
    Q_INVOKABLE bool shouldInterceptClose() const;
    Q_INVOKABLE void showMainWindow();
    Q_INVOKABLE void hideMainWindow();
    Q_INVOKABLE void requestQuit();
    Q_INVOKABLE void notifyMinimizedToTrayOnce();
    Q_INVOKABLE void showNotification(const QString& title, const QString& message);
    Q_INVOKABLE void refreshMenuStrings();

signals:
    void settingsChanged();
    void showHostDashboardRequested();
    void openPairingApprovalRequested(const QString& pairingId, const QString& clientName, const QString& address);

private slots:
    void handleTrayActivated(QSystemTrayIcon::ActivationReason reason);
    void handleTrayMessageClicked();
    void handleNewPairingRequest(const QString& pairingId, const QString& clientName, const QString& address);

private:
    void loadSettings();
    void saveSettings();
    void rebuildMenu();

    QWindow* m_MainWindow = nullptr;
    QSystemTrayIcon* m_TrayIcon = nullptr;
    QMenu* m_Menu = nullptr;

    QAction* m_ShowHideAction = nullptr;
    QAction* m_HostDashboardAction = nullptr;
    QAction* m_HostStatusAction = nullptr;
    QAction* m_PeerIdAction = nullptr;
    QAction* m_ToggleHostAction = nullptr;
    QAction* m_CopyPeerIdAction = nullptr;
    QAction* m_TogglePublishAction = nullptr;
    QAction* m_StartupAction = nullptr;
    QAction* m_QuitAction = nullptr;

    bool m_MinimizeToTray = true;
    bool m_StartMinimized = false;
    bool m_CliStartMinimized = false;
    bool m_ForceQuit = false;
    bool m_NotifiedMinimized = false;
    bool m_Initialized = false;

    QString m_LastPairingId;
    QString m_LastPairingClientName;
    QString m_LastPairingAddress;
};
