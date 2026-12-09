#pragma once

#include <QJsonObject>
#include <QMap>
#include <QMutex>
#include <QObject>
#include <QSet>
#include <QStringList>
#include <QTimer>
#include <QVariant>
#include <QVariantList>
#include <QVariantMap>

class QNetworkAccessManager;
class QNetworkReply;
class QNetworkRequest;

class RustDeskApiManager : public QObject
{
    Q_OBJECT

    Q_PROPERTY(bool loggedIn READ isLoggedIn NOTIFY loggedInChanged)
    Q_PROPERTY(bool busy READ isBusy NOTIFY stateChanged)
    Q_PROPERTY(bool syncingDirectory READ isSyncingDirectory NOTIFY stateChanged)
    Q_PROPERTY(QString username READ username NOTIFY userChanged)
    Q_PROPERTY(QString displayName READ displayName NOTIFY userChanged)
    Q_PROPERTY(QString email READ email NOTIFY userChanged)
    Q_PROPERTY(bool isAdmin READ isAdmin NOTIFY userChanged)
    Q_PROPERTY(QString statusMessage READ statusMessage NOTIFY feedbackChanged)
    Q_PROPERTY(QString lastError READ lastError NOTIFY feedbackChanged)

    Q_PROPERTY(QVariantList oidcProviders READ oidcProviders NOTIFY loginOptionsChanged)
    Q_PROPERTY(bool challengeRequired READ isChallengeRequired NOTIFY challengeChanged)
    Q_PROPERTY(bool challengeIsTotp READ isChallengeIsTotp NOTIFY challengeChanged)
    Q_PROPERTY(bool oidcPolling READ isOidcPolling NOTIFY oidcChanged)
    Q_PROPERTY(QString oidcProviderActive READ oidcProviderActive NOTIFY oidcChanged)
    Q_PROPERTY(QString oidcAuthUrl READ oidcAuthUrl NOTIFY oidcChanged)

    Q_PROPERTY(bool legacyAbMode READ isLegacyAbMode NOTIFY directoryChanged)
    Q_PROPERTY(int maxPeersLimit READ maxPeersLimit NOTIFY directoryChanged)
    Q_PROPERTY(QVariantList addressBookProfiles READ addressBookProfiles NOTIFY directoryChanged)
    Q_PROPERTY(QString currentAbGuid READ currentAbGuid WRITE setCurrentAbGuid NOTIFY directoryChanged)
    Q_PROPERTY(QVariantList addressBookPeers READ addressBookPeers NOTIFY directoryChanged)
    Q_PROPERTY(QVariantList addressBookTags READ addressBookTags NOTIFY directoryChanged)
    Q_PROPERTY(QVariantList deviceGroups READ deviceGroups NOTIFY directoryChanged)
    Q_PROPERTY(QVariantList accessiblePeers READ accessiblePeers NOTIFY directoryChanged)
    Q_PROPERTY(QVariantList directoryPeers READ directoryPeers NOTIFY directoryChanged)
    Q_PROPERTY(QVariantList pagedDirectoryPeers READ pagedDirectoryPeers NOTIFY directoryChanged)
    Q_PROPERTY(int directoryPage READ directoryPage NOTIFY directoryPageChanged)
    Q_PROPERTY(int directoryTotalPages READ directoryTotalPages NOTIFY directoryPageChanged)
    Q_PROPERTY(int directoryTotalCount READ directoryTotalCount NOTIFY directoryChanged)
    Q_PROPERTY(int directoryPageSize READ directoryPageSize CONSTANT)

    Q_PROPERTY(QString selectedSourceFilter READ selectedSourceFilter WRITE setSelectedSourceFilter NOTIFY filterChanged)
    Q_PROPERTY(QString selectedTagFilter READ selectedTagFilter WRITE setSelectedTagFilter NOTIFY filterChanged)
    Q_PROPERTY(QString searchFilter READ searchFilter WRITE setSearchFilter NOTIFY filterChanged)

public:
    static RustDeskApiManager* instance();

    explicit RustDeskApiManager(QObject* parent = nullptr);

    // Thread-safe token accessor for worker threads (Connect/Monitor)
    QString accessToken() const;

    bool isLoggedIn() const;
    bool isBusy() const { return m_Busy; }
    bool isSyncingDirectory() const { return m_SyncingDirectory; }
    QString username() const { return m_Username; }
    QString displayName() const { return m_DisplayName; }
    QString email() const { return m_Email; }
    bool isAdmin() const { return m_IsAdmin; }
    QString statusMessage() const { return m_StatusMessage; }
    QString lastError() const { return m_LastError; }

    QVariantList oidcProviders() const { return m_OidcProviders; }
    bool isChallengeRequired() const { return m_ChallengeRequired; }
    bool isChallengeIsTotp() const { return m_ChallengeIsTotp; }
    bool isOidcPolling() const { return m_OidcPolling; }
    QString oidcProviderActive() const { return m_OidcProviderActive; }
    QString oidcAuthUrl() const { return m_OidcAuthUrl; }

    bool isLegacyAbMode() const { return m_LegacyAbMode; }
    int maxPeersLimit() const { return m_MaxPeersLimit; }
    QVariantList addressBookProfiles() const { return m_AddressBookProfiles; }
    QString currentAbGuid() const { return m_CurrentAbGuid; }
    void setCurrentAbGuid(const QString& guid);
    QVariantList addressBookPeers() const { return m_CurrentAbPeers; }
    QVariantList addressBookTags() const { return m_CurrentAbTags; }
    QVariantList deviceGroups() const { return m_DeviceGroups; }
    QVariantList accessiblePeers() const { return m_AccessiblePeers; }
    QVariantList directoryPeers() const { return m_FilteredDirectoryPeers; }
    QVariantList pagedDirectoryPeers() const { return m_PagedDirectoryPeers; }
    int directoryPage() const { return m_DirectoryPage; }
    int directoryTotalPages() const { return m_DirectoryTotalPages; }
    int directoryTotalCount() const { return m_FilteredDirectoryPeers.size(); }
    int directoryPageSize() const;

    QString selectedSourceFilter() const { return m_SelectedSourceFilter; }
    void setSelectedSourceFilter(const QString& filter);
    QString selectedTagFilter() const { return m_SelectedTagFilter; }
    void setSelectedTagFilter(const QString& tag);
    QString searchFilter() const { return m_SearchFilter; }
    void setSearchFilter(const QString& query);

    Q_INVOKABLE void fetchLoginOptions();
    Q_INVOKABLE void loginWithPassword(const QString& username, const QString& password);
    Q_INVOKABLE void submitVerificationCode(const QString& code);
    Q_INVOKABLE void cancelChallenge();
    Q_INVOKABLE void startOidcLogin(const QString& providerName);
    Q_INVOKABLE void cancelOidcLogin();
    Q_INVOKABLE void verifySession();
    Q_INVOKABLE void logout();
    Q_INVOKABLE void syncDirectory();
    Q_INVOKABLE void refreshOnlineStates();
    Q_INVOKABLE void clearFeedback();

    // Directory pagination & pinning
    Q_INVOKABLE void setDirectoryPage(int page);
    Q_INVOKABLE void nextDirectoryPage();
    Q_INVOKABLE void prevDirectoryPage();
    Q_INVOKABLE void jumpToDirectoryPage(const QString& pageText);
    Q_INVOKABLE void togglePinPeer(const QString& peerId);
    Q_INVOKABLE bool isPeerPinned(const QString& peerId) const;

    // Address book CRUD
    Q_INVOKABLE void addPeerToAddressBook(const QString& abGuid,
                                          const QString& peerId,
                                          const QString& alias,
                                          const QString& note,
                                          const QStringList& tags);
    Q_INVOKABLE void updateAddressBookPeer(const QString& abGuid,
                                           const QString& peerId,
                                           const QString& alias,
                                           const QString& note,
                                           const QStringList& tags);
    Q_INVOKABLE void removePeerFromAddressBook(const QString& abGuid, const QString& peerId);
    Q_INVOKABLE void addTag(const QString& abGuid, const QString& tagName, qint64 argbColor = 0xFF2196F3);
    Q_INVOKABLE void renameTag(const QString& abGuid, const QString& oldName, const QString& newName);
    Q_INVOKABLE void deleteTag(const QString& abGuid, const QString& tagName);

    void handleApiServerChanged(const QString& oldApi, const QString& newApi);

signals:
    void loggedInChanged();
    void stateChanged();
    void userChanged();
    void feedbackChanged();
    void loginOptionsChanged();
    void challengeChanged();
    void oidcChanged();
    void directoryChanged();
    void directoryPageChanged();
    void filterChanged();

private:
    struct AbCache {
        QVariantList peers;
        QVariantList tags;
    };

    QString baseApiUrl() const;
    QNetworkRequest makeRequest(const QString& pathAndQuery, bool includeAuth, bool emptyPost = false) const;
    QJsonObject buildDeviceInfo() const;
    QString localOsTag() const;

    void setToken(const QString& token);
    void saveSessionState();
    void loadSessionState();
    void savePinnedPeerIds() const;
    void updatePagedDirectorySlice();
    void resetSession(bool resetDirectory, const QString& reason = QString());
    void applyUserPayload(const QJsonObject& userObj);
    void handleLoginResponse(const QJsonObject& obj, const QString& fallbackUsername);

    void setBusy(bool busy);
    void setSyncing(bool syncing);
    void setError(const QString& err);
    void setStatus(const QString& msg);

    // Address book internal pipeline
    void pullPersonalAb();
    void pullAbSettings();
    void pullSharedProfiles(int page);
    void pullAbContentForProfile(const QString& guid);
    void pullAbPeersPage(const QString& guid, int page, const QVariantList& accumulated);
    void pullAbTags(const QString& guid);
    void pullLegacyAb();
    void pushLegacyAb(const QString& successStatus);
    void finishAbPull();

    // Device groups & accessible devices pipeline
    void pullAccessibleDevices();
    void pullDeviceGroupsPage(int page, const QVariantList& accumulated);
    void pullAccessiblePeersPage(int page, const QVariantList& accumulated);

    void rebuildFilteredDirectory();
    bool isAbReadOnly(const QString& guid) const;
    QVariantMap profileByGuid(const QString& guid) const;

    // Background unauthenticated host sync (controlled host never requires login)
    void uploadHostSysinfoIfNeeded(bool force = false);
    void sendHostHeartbeat();
    static bool isPublicRustDeskApi(const QString& apiUrl);

    // Polling helpers
    void pollOidcAuthStatus();

    mutable QMutex m_TokenMutex;
    QString m_AccessToken;

    QNetworkAccessManager* m_Nam = nullptr;
    QTimer* m_OidcPollTimer = nullptr;
    QTimer* m_OnlineRefreshTimer = nullptr;
    QTimer* m_HostHeartbeatTimer = nullptr;

    bool m_Busy = false;
    bool m_SyncingDirectory = false;
    int m_PendingAbFetches = 0;
    int m_PendingGroupFetches = 0;

    QString m_Username;
    QString m_DisplayName;
    QString m_Email;
    bool m_IsAdmin = false;
    QString m_StatusMessage;
    QString m_LastError;

    QVariantList m_OidcProviders;

    // 2FA / Email challenge state
    bool m_ChallengeRequired = false;
    bool m_ChallengeIsTotp = false;
    QString m_ChallengeUsername;
    QString m_ChallengeSecret;

    // OIDC polling state
    bool m_OidcPolling = false;
    QString m_OidcProviderActive;
    QString m_OidcAuthCode;
    QString m_OidcAuthUrl;
    int m_OidcPollCount = 0;

    // Directory state
    bool m_LegacyAbMode = false;
    QString m_PersonalAbGuid;
    int m_MaxPeersLimit = 0;
    QVariantList m_AddressBookProfiles;
    QString m_CurrentAbGuid;
    QMap<QString, AbCache> m_AbCaches;
    QVariantList m_CurrentAbPeers;
    QVariantList m_CurrentAbTags;
    QVariantList m_DeviceGroups;
    QVariantList m_AccessiblePeers;
    QVariantList m_FilteredDirectoryPeers;
    QVariantList m_PagedDirectoryPeers;
    QStringList m_PinnedPeerIds;
    int m_DirectoryPage = 1;
    int m_DirectoryTotalPages = 1;
    QMap<QString, bool> m_OnlineStates;

    QString m_SelectedSourceFilter = QStringLiteral("all");
    QString m_SelectedTagFilter;
    QString m_SearchFilter;

    // Host sysinfo sync state (controlled machine)
    bool m_SysinfoUploaded = false;
    QString m_SysinfoApiUrl;
};
