#include "sunlighttraymanager.h"
#include "sunlighthostmanager.h"
#include "sunlightnetworkmanager.h"

#include <QApplication>
#include <QClipboard>
#include <QCoreApplication>
#include <QDir>
#include <QGuiApplication>
#include <QIcon>
#include <QSettings>

namespace {
constexpr const char* TRAY_SETTINGS_GROUP = "SunlightTray";
#ifdef Q_OS_WIN32
constexpr const char* WIN_RUN_REG_PATH = "HKEY_CURRENT_USER\\Software\\Microsoft\\Windows\\CurrentVersion\\Run";
constexpr const char* WIN_RUN_VALUE_NAME = "Sunlight";
#endif
}

SunlightTrayManager* SunlightTrayManager::instance()
{
    static SunlightTrayManager* s_Instance = new SunlightTrayManager();
    return s_Instance;
}

SunlightTrayManager::SunlightTrayManager(QObject* parent)
    : QObject(parent)
{
    loadSettings();
}

SunlightTrayManager::~SunlightTrayManager()
{
    if (m_TrayIcon) {
        m_TrayIcon->hide();
    }
    delete m_Menu;
    m_Menu = nullptr;
}

void SunlightTrayManager::loadSettings()
{
    QSettings settings;
    settings.beginGroup(TRAY_SETTINGS_GROUP);
    m_MinimizeToTray = settings.value("minimizeToTray", true).toBool();
    m_StartMinimized = settings.value("startMinimized", false).toBool();
    settings.endGroup();
}

void SunlightTrayManager::saveSettings()
{
    QSettings settings;
    settings.beginGroup(TRAY_SETTINGS_GROUP);
    settings.setValue("minimizeToTray", m_MinimizeToTray);
    settings.setValue("startMinimized", m_StartMinimized);
    settings.endGroup();
}

bool SunlightTrayManager::trayAvailable() const
{
    return QSystemTrayIcon::isSystemTrayAvailable();
}

void SunlightTrayManager::setMinimizeToTray(bool enabled)
{
    if (m_MinimizeToTray == enabled) {
        return;
    }
    m_MinimizeToTray = enabled;
    saveSettings();
    emit settingsChanged();
}

void SunlightTrayManager::setStartMinimized(bool enabled)
{
    if (m_StartMinimized == enabled) {
        return;
    }
    m_StartMinimized = enabled;
    saveSettings();
    emit settingsChanged();
}

bool SunlightTrayManager::launchAtWindowsStartup() const
{
#ifdef Q_OS_WIN32
    QSettings runReg(QString::fromLatin1(WIN_RUN_REG_PATH), QSettings::NativeFormat);
    return !runReg.value(QString::fromLatin1(WIN_RUN_VALUE_NAME)).toString().trimmed().isEmpty();
#else
    return false;
#endif
}

void SunlightTrayManager::setLaunchAtWindowsStartup(bool enabled)
{
#ifdef Q_OS_WIN32
    QSettings runReg(QString::fromLatin1(WIN_RUN_REG_PATH), QSettings::NativeFormat);
    if (enabled) {
        const QString exePath = QDir::toNativeSeparators(QCoreApplication::applicationFilePath());
        runReg.setValue(QString::fromLatin1(WIN_RUN_VALUE_NAME),
                        QStringLiteral("\"%1\" --minimized").arg(exePath));
    } else {
        runReg.remove(QString::fromLatin1(WIN_RUN_VALUE_NAME));
    }
    runReg.sync();
    refreshMenuStrings();
    emit settingsChanged();
#else
    Q_UNUSED(enabled);
#endif
}

void SunlightTrayManager::setCliStartMinimized(bool cliStartMinimized)
{
    m_CliStartMinimized = cliStartMinimized;
}

void SunlightTrayManager::initialize(QWindow* mainWindow, bool cliStartMinimized)
{
    m_MainWindow = mainWindow;
    m_CliStartMinimized = cliStartMinimized;

    if (m_Initialized) {
        refreshMenuStrings();
        return;
    }
    m_Initialized = true;

    if (!QSystemTrayIcon::isSystemTrayAvailable()) {
        return;
    }

    QIcon trayIcon(QStringLiteral(":/res/moonlight.svg"));
    if (trayIcon.isNull() && QGuiApplication::windowIcon().isNull() == false) {
        trayIcon = QGuiApplication::windowIcon();
    }

    m_TrayIcon = new QSystemTrayIcon(trayIcon, this);
    m_Menu = new QMenu();
    rebuildMenu();
    m_TrayIcon->setContextMenu(m_Menu);

    connect(m_TrayIcon, &QSystemTrayIcon::activated,
            this, &SunlightTrayManager::handleTrayActivated);
    connect(m_TrayIcon, &QSystemTrayIcon::messageClicked,
            this, &SunlightTrayManager::handleTrayMessageClicked);

    connect(SunlightHostManager::instance(), &SunlightHostManager::statusChanged,
            this, &SunlightTrayManager::refreshMenuStrings);
    connect(SunlightHostManager::instance(), &SunlightHostManager::configChanged,
            this, &SunlightTrayManager::refreshMenuStrings);
    connect(SunlightHostManager::instance(), &SunlightHostManager::newPairingRequestDetected,
            this, &SunlightTrayManager::handleNewPairingRequest);

    connect(SunlightNetworkManager::instance(), &SunlightNetworkManager::statusChanged,
            this, &SunlightTrayManager::refreshMenuStrings);
    connect(SunlightNetworkManager::instance(), &SunlightNetworkManager::identityChanged,
            this, &SunlightTrayManager::refreshMenuStrings);

    if (m_MainWindow) {
        connect(m_MainWindow, &QWindow::visibleChanged,
                this, &SunlightTrayManager::refreshMenuStrings);
    }

    refreshMenuStrings();
    m_TrayIcon->show();
}

void SunlightTrayManager::rebuildMenu()
{
    if (!m_Menu) {
        return;
    }
    m_Menu->clear();

    m_ShowHideAction = m_Menu->addAction(QString(), this, [this]() {
        if (m_MainWindow && m_MainWindow->isVisible()) {
            hideMainWindow();
        } else {
            showMainWindow();
        }
    });

    m_HostDashboardAction = m_Menu->addAction(QString(), this, [this]() {
        showMainWindow();
        emit showHostDashboardRequested();
    });

    m_Menu->addSeparator();

    m_HostStatusAction = m_Menu->addAction(QString());
    m_HostStatusAction->setEnabled(false);

    m_PeerIdAction = m_Menu->addAction(QString());
    m_PeerIdAction->setEnabled(false);

    m_ToggleHostAction = m_Menu->addAction(QString(), this, []() {
        auto* host = SunlightHostManager::instance();
        if (host->hostRunning()) {
            host->stopHost();
        } else {
            host->startHost();
        }
    });

    m_CopyPeerIdAction = m_Menu->addAction(QString(), this, [this]() {
        if (QClipboard* cb = QGuiApplication::clipboard()) {
            cb->setText(SunlightNetworkManager::instance()->peerIdRaw());
            showNotification(tr("Sunlight"),
                             tr("Copied Peer ID: %1").arg(SunlightNetworkManager::instance()->peerId()));
        }
    });

    m_TogglePublishAction = m_Menu->addAction(QString(), this, []() {
        auto* net = SunlightNetworkManager::instance();
        net->setHostPublishEnabled(!net->hostPublishEnabled());
    });

    m_Menu->addSeparator();

#ifdef Q_OS_WIN32
    m_StartupAction = m_Menu->addAction(QString(), this, [this](bool checked) {
        setLaunchAtWindowsStartup(checked);
    });
    m_StartupAction->setCheckable(true);
#endif

    m_QuitAction = m_Menu->addAction(QString(), this, &SunlightTrayManager::requestQuit);
}

void SunlightTrayManager::refreshMenuStrings()
{
    if (!m_TrayIcon || !m_Menu) {
        return;
    }

    auto* host = SunlightHostManager::instance();
    auto* net = SunlightNetworkManager::instance();

    const bool winVisible = m_MainWindow && m_MainWindow->isVisible();
    m_ShowHideAction->setText(winVisible ? tr("Hide Sunlight Window") : tr("Show Sunlight Window"));
    m_HostDashboardAction->setText(tr("This PC Host & Authorization"));

    m_HostStatusAction->setText(tr("Host Engine: %1").arg(host->hostStateText()));
    m_PeerIdAction->setText(tr("Peer ID: %1").arg(net->peerId()));

    m_ToggleHostAction->setEnabled(host->hostInstalled());
    m_ToggleHostAction->setText(host->hostRunning() ? tr("Stop Host Engine") : tr("Start Host Engine"));

    m_CopyPeerIdAction->setText(tr("Copy Peer ID"));
    m_TogglePublishAction->setText(net->hostPublishEnabled()
                                       ? tr("Disable Remote Network Publishing")
                                       : tr("Enable Remote Network Publishing"));

#ifdef Q_OS_WIN32
    if (m_StartupAction) {
        m_StartupAction->setText(tr("Launch at Windows Startup"));
        m_StartupAction->setChecked(launchAtWindowsStartup());
    }
#endif

    m_QuitAction->setText(tr("Quit Sunlight"));

    const QString tip = tr("Sunlight (%1) · Peer ID: %2")
            .arg(host->hostStateText())
            .arg(net->peerId());
    m_TrayIcon->setToolTip(tip);
}

bool SunlightTrayManager::shouldInterceptClose() const
{
    return trayAvailable() && m_MinimizeToTray && !m_ForceQuit;
}

void SunlightTrayManager::showMainWindow()
{
    if (!m_MainWindow) {
        return;
    }
    if (!m_MainWindow->isVisible()) {
        m_MainWindow->show();
    }
    if (m_MainWindow->windowState() & Qt::WindowMinimized) {
        m_MainWindow->setWindowStates(m_MainWindow->windowStates() & ~Qt::WindowStates(Qt::WindowMinimized));
    }
    m_MainWindow->raise();
    m_MainWindow->requestActivate();
    refreshMenuStrings();
}

void SunlightTrayManager::hideMainWindow()
{
    if (m_MainWindow) {
        m_MainWindow->hide();
        refreshMenuStrings();
    }
}

void SunlightTrayManager::requestQuit()
{
    m_ForceQuit = true;
    if (m_TrayIcon) {
        m_TrayIcon->hide();
    }
    QCoreApplication::quit();
}

void SunlightTrayManager::notifyMinimizedToTrayOnce()
{
    if (m_NotifiedMinimized || !m_TrayIcon) {
        return;
    }
    m_NotifiedMinimized = true;
    showNotification(tr("Sunlight is running in the background"),
                     tr("Host services and remote authorization remain active in the system tray."));
}

void SunlightTrayManager::showNotification(const QString& title, const QString& message)
{
    if (m_TrayIcon && m_TrayIcon->isVisible()) {
        m_TrayIcon->showMessage(title, message, QSystemTrayIcon::Information, 5000);
    }
}

void SunlightTrayManager::handleTrayActivated(QSystemTrayIcon::ActivationReason reason)
{
    if (reason == QSystemTrayIcon::Trigger || reason == QSystemTrayIcon::DoubleClick) {
        if (m_MainWindow && m_MainWindow->isVisible()) {
            m_MainWindow->raise();
            m_MainWindow->requestActivate();
        } else {
            showMainWindow();
        }
    }
}

void SunlightTrayManager::handleTrayMessageClicked()
{
    showMainWindow();
    if (!m_LastPairingId.isEmpty()) {
        emit openPairingApprovalRequested(m_LastPairingId, m_LastPairingClientName, m_LastPairingAddress);
    } else {
        emit showHostDashboardRequested();
    }
}

void SunlightTrayManager::handleNewPairingRequest(const QString& pairingId, const QString& clientName, const QString& address)
{
    m_LastPairingId = pairingId;
    m_LastPairingClientName = clientName;
    m_LastPairingAddress = address;

    const QString caller = clientName.trimmed().isEmpty() ? address : QStringLiteral("%1 (%2)").arg(clientName, address);
    showNotification(tr("New Client Pairing Request"),
                     tr("%1 is requesting permission to stream from this PC. Click to enter the 4-digit PIN.").arg(caller));
}
