#include "rustdeskapi.h"
#include "dpapisecret.h"
#include "sunlightnetworkmanager.h"

#include <QColor>
#include <QCoreApplication>
#include <QDesktopServices>
#include <QHostInfo>
#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>
#include <QMutexLocker>
#include <QNetworkAccessManager>
#include <QNetworkReply>
#include <QNetworkRequest>
#include <QSettings>
#include <QSysInfo>
#include <QUrl>
#include <QUrlQuery>
#include <algorithm>

namespace {
constexpr const char* API_SETTINGS_GROUP = "RustDeskApi";
constexpr int AB_PAGE_SIZE = 100;
constexpr int DIRECTORY_PAGE_SIZE = 5;
constexpr int OIDC_MAX_POLLS = 180;
}

RustDeskApiManager* RustDeskApiManager::instance()
{
    static RustDeskApiManager* s_Instance = new RustDeskApiManager();
    return s_Instance;
}

RustDeskApiManager::RustDeskApiManager(QObject* parent)
    : QObject(parent),
      m_Nam(new QNetworkAccessManager(this)),
      m_OidcPollTimer(new QTimer(this)),
      m_OnlineRefreshTimer(new QTimer(this)),
      m_HostHeartbeatTimer(new QTimer(this))
{
    loadSessionState();

    m_OidcPollTimer->setInterval(1000);
    connect(m_OidcPollTimer, &QTimer::timeout, this, &RustDeskApiManager::pollOidcAuthStatus);

    m_OnlineRefreshTimer->setInterval(15000);
    connect(m_OnlineRefreshTimer, &QTimer::timeout, this, &RustDeskApiManager::refreshOnlineStates);
    m_OnlineRefreshTimer->start();

    m_HostHeartbeatTimer->setInterval(30000);
    connect(m_HostHeartbeatTimer, &QTimer::timeout, this, &RustDeskApiManager::sendHostHeartbeat);

    SunlightNetworkManager* net = SunlightNetworkManager::instance();
    connect(net, &SunlightNetworkManager::onlineStatesUpdated,
            this, [this](const QVariantMap& map) {
        for (auto it = map.cbegin(); it != map.cend(); ++it) {
            m_OnlineStates.insert(it.key(), it.value().toBool());
        }
        rebuildFilteredDirectory();
    });
    connect(net, &SunlightNetworkManager::effectiveApiServerChanged,
            this, &RustDeskApiManager::handleApiServerChanged);
    connect(net, &SunlightNetworkManager::statusChanged,
            this, [this, net]() {
        if (net->hostPublished() && net->rendezvousConnected()) {
            uploadHostSysinfoIfNeeded(false);
            if (!m_HostHeartbeatTimer->isActive()) {
                m_HostHeartbeatTimer->start();
            }
        } else {
            m_HostHeartbeatTimer->stop();
        }
    });

    QTimer::singleShot(400, this, [this]() {
        fetchLoginOptions();
        if (isLoggedIn()) {
            verifySession();
        }
    });
}

QString RustDeskApiManager::accessToken() const
{
    QMutexLocker locker(&m_TokenMutex);
    return m_AccessToken;
}

bool RustDeskApiManager::isLoggedIn() const
{
    QMutexLocker locker(&m_TokenMutex);
    return !m_AccessToken.isEmpty();
}

void RustDeskApiManager::setToken(const QString& token)
{
    bool changed = false;
    {
        QMutexLocker locker(&m_TokenMutex);
        if (m_AccessToken != token) {
            const bool wasLoggedIn = !m_AccessToken.isEmpty();
            const bool nowLoggedIn = !token.isEmpty();
            m_AccessToken = token;
            changed = (wasLoggedIn != nowLoggedIn);
        }
    }
    if (changed) {
        emit loggedInChanged();
    }
}

void RustDeskApiManager::saveSessionState()
{
    QSettings settings;
    settings.beginGroup(API_SETTINGS_GROUP);
    settings.setValue(QStringLiteral("accessToken"), SunlightSecret::protectSecret(accessToken()));
    settings.setValue(QStringLiteral("username"), m_Username);
    settings.setValue(QStringLiteral("displayName"), m_DisplayName);
    settings.setValue(QStringLiteral("email"), m_Email);
    settings.setValue(QStringLiteral("isAdmin"), m_IsAdmin);
    settings.endGroup();
}

void RustDeskApiManager::loadSessionState()
{
    QSettings settings;
    settings.beginGroup(API_SETTINGS_GROUP);
    bool legacyPlain = false;
    const QString tok = SunlightSecret::unprotectSecret(
        settings.value(QStringLiteral("accessToken")).toString(), &legacyPlain);
    if (legacyPlain && !tok.isEmpty()) {
        settings.setValue(QStringLiteral("accessToken"), SunlightSecret::protectSecret(tok));
    }
    m_Username = settings.value(QStringLiteral("username")).toString();
    m_DisplayName = settings.value(QStringLiteral("displayName")).toString();
    m_Email = settings.value(QStringLiteral("email")).toString();
    m_IsAdmin = settings.value(QStringLiteral("isAdmin")).toBool();
    m_PinnedPeerIds.clear();
    const QStringList rawPinned = settings.value(QStringLiteral("pinnedPeerIds")).toStringList();
    for (const QString& id : rawPinned) {
        const QString clean = id.trimmed();
        if (!clean.isEmpty() && !m_PinnedPeerIds.contains(clean)) {
            m_PinnedPeerIds.append(clean);
        }
    }
    settings.endGroup();

    setToken(tok);
}

void RustDeskApiManager::savePinnedPeerIds() const
{
    QSettings settings;
    settings.beginGroup(API_SETTINGS_GROUP);
    settings.setValue(QStringLiteral("pinnedPeerIds"), m_PinnedPeerIds);
    settings.endGroup();
}

QString RustDeskApiManager::baseApiUrl() const
{
    return SunlightNetworkManager::instance()->effectiveApiServer();
}

bool RustDeskApiManager::isPublicRustDeskApi(const QString& apiUrl)
{
    const QUrl url(apiUrl);
    const QString host = url.host().toLower();
    return host == QStringLiteral("rustdesk.com") || host.endsWith(QStringLiteral(".rustdesk.com"));
}

QNetworkRequest RustDeskApiManager::makeRequest(const QString& pathAndQuery, bool includeAuth, bool emptyPost) const
{
    QString base = baseApiUrl();
    while (base.endsWith(QLatin1Char('/'))) {
        base.chop(1);
    }
    const QString fullUrl = base + pathAndQuery;
    QNetworkRequest req{QUrl(fullUrl)};
    req.setHeader(QNetworkRequest::ContentTypeHeader, QByteArray("application/json"));
    req.setRawHeader("Accept", "application/json");
    if (emptyPost) {
        req.setHeader(QNetworkRequest::ContentLengthHeader, 0);
    }
    if (includeAuth) {
        const QString tok = accessToken();
        if (!tok.isEmpty()) {
            req.setRawHeader("Authorization", QByteArray("Bearer ") + tok.toUtf8());
        }
    }
    return req;
}

QString RustDeskApiManager::localOsTag() const
{
#if defined(Q_OS_WIN32)
    return QStringLiteral("windows");
#elif defined(Q_OS_DARWIN)
    return QStringLiteral("macos");
#else
    return QStringLiteral("linux");
#endif
}

QJsonObject RustDeskApiManager::buildDeviceInfo() const
{
    QJsonObject info;
    info.insert(QStringLiteral("os"), localOsTag());
    info.insert(QStringLiteral("type"), QStringLiteral("client"));
    info.insert(QStringLiteral("name"), QHostInfo::localHostName());
    return info;
}

void RustDeskApiManager::setBusy(bool busy)
{
    if (m_Busy != busy) {
        m_Busy = busy;
        emit stateChanged();
    }
}

void RustDeskApiManager::setSyncing(bool syncing)
{
    if (m_SyncingDirectory != syncing) {
        m_SyncingDirectory = syncing;
        emit stateChanged();
    }
}

void RustDeskApiManager::setError(const QString& err)
{
    m_LastError = err;
    if (!err.isEmpty()) {
        m_StatusMessage.clear();
    }
    emit feedbackChanged();
}

void RustDeskApiManager::setStatus(const QString& msg)
{
    m_StatusMessage = msg;
    if (!msg.isEmpty()) {
        m_LastError.clear();
    }
    emit feedbackChanged();
}

void RustDeskApiManager::clearFeedback()
{
    if (!m_StatusMessage.isEmpty() || !m_LastError.isEmpty()) {
        m_StatusMessage.clear();
        m_LastError.clear();
        emit feedbackChanged();
    }
}

void RustDeskApiManager::resetSession(bool resetDirectory, const QString& reason)
{
    cancelOidcLogin();
    if (m_ChallengeRequired) {
        m_ChallengeRequired = false;
        m_ChallengeIsTotp = false;
        m_ChallengeSecret.clear();
        m_ChallengeUsername.clear();
        emit challengeChanged();
    }

    setToken(QString());
    m_Username.clear();
    m_DisplayName.clear();
    m_Email.clear();
    m_IsAdmin = false;
    saveSessionState();
    emit userChanged();

    if (resetDirectory) {
        m_LegacyAbMode = false;
        m_PersonalAbGuid.clear();
        m_MaxPeersLimit = 0;
        m_AddressBookProfiles.clear();
        m_CurrentAbGuid.clear();
        m_AbCaches.clear();
        m_CurrentAbPeers.clear();
        m_CurrentAbTags.clear();
        m_DeviceGroups.clear();
        m_AccessiblePeers.clear();
        m_FilteredDirectoryPeers.clear();
        m_PagedDirectoryPeers.clear();
        m_DirectoryPage = 1;
        m_DirectoryTotalPages = 1;
        m_OnlineStates.clear();
        emit directoryPageChanged();
        emit directoryChanged();
    }

    if (!reason.isEmpty()) {
        setError(reason);
    }
}

void RustDeskApiManager::handleApiServerChanged(const QString& oldApi, const QString& newApi)
{
    m_SysinfoUploaded = false;
    if (oldApi == newApi) {
        return;
    }

    const QString oldTok = accessToken();
    if (!oldTok.isEmpty() && !oldApi.isEmpty()) {
        // Best-effort logout against the previous API server
        QString prevBase = oldApi;
        while (prevBase.endsWith(QLatin1Char('/'))) {
            prevBase.chop(1);
        }
        QNetworkRequest req{QUrl(prevBase + QStringLiteral("/api/logout"))};
        req.setHeader(QNetworkRequest::ContentTypeHeader, QByteArray("application/json"));
        req.setRawHeader("Authorization", QByteArray("Bearer ") + oldTok.toUtf8());
        req.setTransferTimeout(2000);
        QJsonObject body;
        body.insert(QStringLiteral("id"), SunlightNetworkManager::instance()->peerIdRaw());
        body.insert(QStringLiteral("uuid"), SunlightNetworkManager::instance()->deviceUuidB64());
        QNetworkReply* reply = m_Nam->post(req, QJsonDocument(body).toJson(QJsonDocument::Compact));
        connect(reply, &QNetworkReply::finished, reply, &QObject::deleteLater);
    }

    resetSession(true);
    fetchLoginOptions();
}

void RustDeskApiManager::applyUserPayload(const QJsonObject& userObj)
{
    m_Username = userObj.value(QStringLiteral("name")).toString();
    m_DisplayName = userObj.value(QStringLiteral("display_name")).toString();
    if (m_DisplayName.isEmpty()) {
        m_DisplayName = m_Username;
    }
    m_Email = userObj.value(QStringLiteral("email")).toString();
    m_IsAdmin = userObj.value(QStringLiteral("is_admin")).toBool(false);
    saveSessionState();
    emit userChanged();
}

void RustDeskApiManager::fetchLoginOptions()
{
    const QString base = baseApiUrl();
    if (base.isEmpty()) {
        if (!m_OidcProviders.isEmpty()) {
            m_OidcProviders.clear();
            emit loginOptionsChanged();
        }
        return;
    }

    QNetworkRequest req = makeRequest(QStringLiteral("/api/login-options"), false);
    req.setTransferTimeout(8000);
    QNetworkReply* reply = m_Nam->get(req);
    connect(reply, &QNetworkReply::finished, this, [this, reply]() {
        reply->deleteLater();
        if (reply->error() != QNetworkReply::NoError) {
            return;
        }
        const QJsonDocument doc = QJsonDocument::fromJson(reply->readAll());
        if (!doc.isArray()) {
            return;
        }
        QVariantList commonList;
        QVariantList legacyList;
        const QJsonArray arr = doc.array();
        for (const QJsonValue& val : arr) {
            const QString s = val.toString();
            if (s.startsWith(QStringLiteral("common-oidc/"))) {
                const QString jsonStr = s.mid(QStringLiteral("common-oidc/").size());
                const QJsonDocument sub = QJsonDocument::fromJson(jsonStr.toUtf8());
                if (sub.isArray()) {
                    for (const QJsonValue& pv : sub.array()) {
                        const QJsonObject po = pv.toObject();
                        const QString name = po.value(QStringLiteral("name")).toString().trimmed();
                        if (!name.isEmpty()) {
                            QVariantMap m;
                            m.insert(QStringLiteral("name"), name);
                            m.insert(QStringLiteral("icon"), po.value(QStringLiteral("icon")).toString());
                            commonList.append(m);
                        }
                    }
                }
            } else if (s.startsWith(QStringLiteral("oidc/"))) {
                const QString name = s.mid(QStringLiteral("oidc/").size()).trimmed();
                if (!name.isEmpty()) {
                    QVariantMap m;
                    m.insert(QStringLiteral("name"), name);
                    m.insert(QStringLiteral("icon"), QString());
                    legacyList.append(m);
                }
            }
        }
        m_OidcProviders = !commonList.isEmpty() ? commonList : legacyList;
        emit loginOptionsChanged();
    });
}

void RustDeskApiManager::loginWithPassword(const QString& username, const QString& password)
{
    const QString user = username.trimmed();
    if (user.isEmpty() || password.isEmpty()) {
        setError(tr("Please enter both username and password."));
        return;
    }
    if (baseApiUrl().isEmpty()) {
        setError(tr("Please configure your ID Server or API Server first."));
        return;
    }

    cancelOidcLogin();
    clearFeedback();
    setBusy(true);

    QJsonObject body;
    body.insert(QStringLiteral("username"), user);
    body.insert(QStringLiteral("password"), password);
    body.insert(QStringLiteral("id"), SunlightNetworkManager::instance()->peerIdRaw());
    body.insert(QStringLiteral("uuid"), SunlightNetworkManager::instance()->deviceUuidB64());
    body.insert(QStringLiteral("autoLogin"), true);
    body.insert(QStringLiteral("type"), QStringLiteral("account"));
    body.insert(QStringLiteral("deviceInfo"), buildDeviceInfo());

    QNetworkRequest req = makeRequest(QStringLiteral("/api/login"), false);
    req.setTransferTimeout(15000);
    QNetworkReply* reply = m_Nam->post(req, QJsonDocument(body).toJson(QJsonDocument::Compact));
    connect(reply, &QNetworkReply::finished, this, [this, reply, user]() {
        reply->deleteLater();
        setBusy(false);

        const QByteArray raw = reply->readAll();
        const QJsonObject obj = QJsonDocument::fromJson(raw).object();
        const QString serverErr = obj.value(QStringLiteral("error")).toString().trimmed();
        if (!serverErr.isEmpty()) {
            setError(serverErr);
            return;
        }
        if (reply->error() != QNetworkReply::NoError) {
            setError(tr("Login failed: %1").arg(reply->errorString()));
            return;
        }
        handleLoginResponse(obj, user);
    });
}

void RustDeskApiManager::handleLoginResponse(const QJsonObject& obj, const QString& fallbackUsername)
{
    const QString serverErr = obj.value(QStringLiteral("error")).toString().trimmed();
    if (!serverErr.isEmpty()) {
        setError(serverErr);
        return;
    }

    const QString type = obj.value(QStringLiteral("type")).toString();
    if (type == QStringLiteral("access_token")) {
        const QString tok = obj.value(QStringLiteral("access_token")).toString();
        if (tok.isEmpty()) {
            setError(tr("Server returned empty access token."));
            return;
        }
        m_ChallengeRequired = false;
        m_ChallengeIsTotp = false;
        m_ChallengeSecret.clear();
        m_ChallengeUsername.clear();
        emit challengeChanged();

        setToken(tok);
        const QJsonObject userObj = obj.value(QStringLiteral("user")).toObject();
        applyUserPayload(userObj);
        setStatus(tr("Signed in as %1.").arg(m_DisplayName.isEmpty() ? fallbackUsername : m_DisplayName));
        syncDirectory();
    } else if (type == QStringLiteral("email_check")) {
        const QString tfaType = obj.value(QStringLiteral("tfa_type")).toString();
        const QJsonObject userObj = obj.value(QStringLiteral("user")).toObject();
        const QString resolvedUser = userObj.value(QStringLiteral("name")).toString(fallbackUsername);
        m_ChallengeRequired = true;
        m_ChallengeIsTotp = (tfaType == QStringLiteral("tfa_check"));
        m_ChallengeUsername = resolvedUser;
        m_ChallengeSecret = obj.value(QStringLiteral("secret")).toString();
        emit challengeChanged();
        setStatus(m_ChallengeIsTotp
                      ? tr("Two-factor authentication required. Enter your 6-digit authenticator code.")
                      : tr("Email verification required. Enter the verification code sent to your email."));
    } else {
        setError(tr("Unexpected login response type: %1").arg(type.isEmpty() ? QStringLiteral("unknown") : type));
    }
}

void RustDeskApiManager::submitVerificationCode(const QString& code)
{
    const QString trimmed = code.trimmed();
    if (trimmed.isEmpty()) {
        setError(tr("Please enter the verification code."));
        return;
    }
    if (!m_ChallengeRequired) {
        return;
    }

    clearFeedback();
    setBusy(true);

    QJsonObject body;
    body.insert(QStringLiteral("username"), m_ChallengeUsername);
    body.insert(QStringLiteral("id"), SunlightNetworkManager::instance()->peerIdRaw());
    body.insert(QStringLiteral("uuid"), SunlightNetworkManager::instance()->deviceUuidB64());
    body.insert(QStringLiteral("autoLogin"), true);
    body.insert(QStringLiteral("type"), QStringLiteral("email_code"));
    body.insert(QStringLiteral("verificationCode"), trimmed);
    if (m_ChallengeIsTotp) {
        body.insert(QStringLiteral("tfaCode"), trimmed);
    }
    body.insert(QStringLiteral("secret"), m_ChallengeSecret);
    body.insert(QStringLiteral("deviceInfo"), buildDeviceInfo());

    QNetworkRequest req = makeRequest(QStringLiteral("/api/login"), false);
    req.setTransferTimeout(15000);
    QNetworkReply* reply = m_Nam->post(req, QJsonDocument(body).toJson(QJsonDocument::Compact));
    connect(reply, &QNetworkReply::finished, this, [this, reply]() {
        reply->deleteLater();
        setBusy(false);

        const QByteArray raw = reply->readAll();
        const QJsonObject obj = QJsonDocument::fromJson(raw).object();
        const QString serverErr = obj.value(QStringLiteral("error")).toString().trimmed();
        if (!serverErr.isEmpty()) {
            setError(serverErr);
            return;
        }
        if (reply->error() != QNetworkReply::NoError) {
            setError(tr("Verification failed: %1").arg(reply->errorString()));
            return;
        }
        handleLoginResponse(obj, m_ChallengeUsername);
    });
}

void RustDeskApiManager::cancelChallenge()
{
    m_ChallengeRequired = false;
    m_ChallengeIsTotp = false;
    m_ChallengeSecret.clear();
    m_ChallengeUsername.clear();
    emit challengeChanged();
}

void RustDeskApiManager::startOidcLogin(const QString& providerName)
{
    const QString op = providerName.trimmed();
    const QString base = baseApiUrl();
    if (base.isEmpty()) {
        setError(tr("Please configure your ID Server or API Server first."));
        return;
    }
    if (op.isEmpty()) {
        return;
    }

    cancelOidcLogin();
    clearFeedback();
    setBusy(true);

    QJsonObject body;
    body.insert(QStringLiteral("op"), op);
    body.insert(QStringLiteral("id"), SunlightNetworkManager::instance()->peerIdRaw());
    body.insert(QStringLiteral("uuid"), SunlightNetworkManager::instance()->deviceUuidB64());
    body.insert(QStringLiteral("deviceInfo"), buildDeviceInfo());
    body.insert(QStringLiteral("apiDomain"), base);

    QNetworkRequest req = makeRequest(QStringLiteral("/api/oidc/auth"), false);
    req.setTransferTimeout(15000);
    QNetworkReply* reply = m_Nam->post(req, QJsonDocument(body).toJson(QJsonDocument::Compact));
    connect(reply, &QNetworkReply::finished, this, [this, reply, op]() {
        reply->deleteLater();
        setBusy(false);

        const QByteArray raw = reply->readAll();
        const QJsonObject obj = QJsonDocument::fromJson(raw).object();
        const QString serverErr = obj.value(QStringLiteral("error")).toString().trimmed();
        if (!serverErr.isEmpty()) {
            setError(serverErr);
            return;
        }
        if (reply->error() != QNetworkReply::NoError) {
            setError(tr("Failed to start SSO login (%1): %2").arg(op, reply->errorString()));
            return;
        }

        const QString code = obj.value(QStringLiteral("code")).toString();
        const QString authUrl = obj.value(QStringLiteral("url")).toString();
        if (code.isEmpty() || authUrl.isEmpty()) {
            setError(tr("Server returned an incomplete OIDC authorization URL."));
            return;
        }

        m_OidcPolling = true;
        m_OidcProviderActive = op;
        m_OidcAuthCode = code;
        m_OidcAuthUrl = authUrl;
        m_OidcPollCount = 0;
        emit oidcChanged();

        setStatus(tr("Opened browser for %1 login. Waiting for authorization...").arg(op));
        QDesktopServices::openUrl(QUrl(authUrl));
        m_OidcPollTimer->start();
    });
}

void RustDeskApiManager::pollOidcAuthStatus()
{
    if (!m_OidcPolling || m_OidcAuthCode.isEmpty()) {
        m_OidcPollTimer->stop();
        return;
    }

    if (++m_OidcPollCount > OIDC_MAX_POLLS) {
        cancelOidcLogin();
        setError(tr("OIDC login timed out. Please try again."));
        return;
    }

    QUrlQuery query;
    query.addQueryItem(QStringLiteral("code"), m_OidcAuthCode);
    query.addQueryItem(QStringLiteral("id"), SunlightNetworkManager::instance()->peerIdRaw());
    query.addQueryItem(QStringLiteral("uuid"), SunlightNetworkManager::instance()->deviceUuidB64());

    QNetworkRequest req = makeRequest(QStringLiteral("/api/oidc/auth-query?") + query.toString(QUrl::FullyEncoded), false);
    req.setTransferTimeout(8000);
    QNetworkReply* reply = m_Nam->get(req);
    connect(reply, &QNetworkReply::finished, this, [this, reply]() {
        reply->deleteLater();
        if (!m_OidcPolling) {
            return;
        }

        const QByteArray raw = reply->readAll();
        const QJsonObject obj = QJsonDocument::fromJson(raw).object();
        const QString serverErr = obj.value(QStringLiteral("error")).toString();
        if (!serverErr.isEmpty()) {
            if (serverErr.contains(QStringLiteral("No authed oidc is found"), Qt::CaseInsensitive)) {
                return; // still waiting for browser callback
            }
            cancelOidcLogin();
            setError(serverErr);
            return;
        }

        if (reply->error() != QNetworkReply::NoError) {
            // Transient network error while polling can be retried until OIDC_MAX_POLLS
            return;
        }

        const QString tok = obj.value(QStringLiteral("access_token")).toString();
        const QString type = obj.value(QStringLiteral("type")).toString();
        if (!tok.isEmpty() || !type.isEmpty()) {
            const QString provider = m_OidcProviderActive;
            cancelOidcLogin();
            if (type.isEmpty() && !tok.isEmpty()) {
                QJsonObject normalized = obj;
                normalized.insert(QStringLiteral("type"), QStringLiteral("access_token"));
                handleLoginResponse(normalized, provider);
            } else {
                handleLoginResponse(obj, provider);
            }
        }
    });
}

void RustDeskApiManager::cancelOidcLogin()
{
    m_OidcPollTimer->stop();
    if (m_OidcPolling || !m_OidcAuthCode.isEmpty() || !m_OidcAuthUrl.isEmpty()) {
        m_OidcPolling = false;
        m_OidcProviderActive.clear();
        m_OidcAuthCode.clear();
        m_OidcAuthUrl.clear();
        m_OidcPollCount = 0;
        emit oidcChanged();
    }
}

void RustDeskApiManager::verifySession()
{
    if (!isLoggedIn() || baseApiUrl().isEmpty()) {
        return;
    }

    QJsonObject body;
    body.insert(QStringLiteral("id"), SunlightNetworkManager::instance()->peerIdRaw());
    body.insert(QStringLiteral("uuid"), SunlightNetworkManager::instance()->deviceUuidB64());

    QNetworkRequest req = makeRequest(QStringLiteral("/api/currentUser"), true);
    req.setTransferTimeout(10000);
    QNetworkReply* reply = m_Nam->post(req, QJsonDocument(body).toJson(QJsonDocument::Compact));
    connect(reply, &QNetworkReply::finished, this, [this, reply]() {
        reply->deleteLater();
        const int httpCode = reply->attribute(QNetworkRequest::HttpStatusCodeAttribute).toInt();
        const QByteArray raw = reply->readAll();
        const QJsonObject obj = QJsonDocument::fromJson(raw).object();

        if (httpCode == 401) {
            resetSession(true, tr("Session expired. Please sign in again."));
            return;
        }
        if (httpCode == 400) {
            resetSession(false);
            return;
        }
        const QString serverErr = obj.value(QStringLiteral("error")).toString().trimmed();
        if (!serverErr.isEmpty()) {
            setError(serverErr);
            return;
        }
        if (reply->error() != QNetworkReply::NoError) {
            return;
        }
        if (!obj.isEmpty()) {
            applyUserPayload(obj);
            syncDirectory();
        }
    });
}

void RustDeskApiManager::logout()
{
    const QString tok = accessToken();
    const QString base = baseApiUrl();
    if (!tok.isEmpty() && !base.isEmpty()) {
        QJsonObject body;
        body.insert(QStringLiteral("id"), SunlightNetworkManager::instance()->peerIdRaw());
        body.insert(QStringLiteral("uuid"), SunlightNetworkManager::instance()->deviceUuidB64());
        QNetworkRequest req = makeRequest(QStringLiteral("/api/logout"), true);
        req.setTransferTimeout(2000);
        QNetworkReply* reply = m_Nam->post(req, QJsonDocument(body).toJson(QJsonDocument::Compact));
        connect(reply, &QNetworkReply::finished, reply, &QObject::deleteLater);
    }

    resetSession(true);
    setStatus(tr("Signed out."));
}

void RustDeskApiManager::syncDirectory()
{
    if (!isLoggedIn() || baseApiUrl().isEmpty()) {
        return;
    }
    setSyncing(true);
    pullPersonalAb();
    pullAccessibleDevices();
}

void RustDeskApiManager::pullPersonalAb()
{
    m_PendingAbFetches = 1;
    QNetworkRequest req = makeRequest(QStringLiteral("/api/ab/personal"), true, true);
    req.setTransferTimeout(12000);
    QNetworkReply* reply = m_Nam->post(req, QByteArray());
    connect(reply, &QNetworkReply::finished, this, [this, reply]() {
        reply->deleteLater();
        m_PendingAbFetches = qMax(0, m_PendingAbFetches - 1);

        const int httpCode = reply->attribute(QNetworkRequest::HttpStatusCodeAttribute).toInt();
        if (httpCode == 401) {
            finishAbPull();
            resetSession(true, tr("Session expired. Please sign in again."));
            return;
        }
        if (httpCode == 404) {
            m_LegacyAbMode = true;
            m_PersonalAbGuid.clear();
            m_AddressBookProfiles.clear();
            QVariantMap personal;
            personal.insert(QStringLiteral("guid"), QStringLiteral("personal"));
            personal.insert(QStringLiteral("name"), tr("Personal Address Book"));
            personal.insert(QStringLiteral("owner"), m_Username);
            personal.insert(QStringLiteral("rule"), 3);
            personal.insert(QStringLiteral("readOnly"), false);
            personal.insert(QStringLiteral("shared"), false);
            m_AddressBookProfiles.append(personal);
            m_CurrentAbGuid = QStringLiteral("personal");
            pullLegacyAb();
            return;
        }

        const QJsonObject obj = QJsonDocument::fromJson(reply->readAll()).object();
        const QString serverErr = obj.value(QStringLiteral("error")).toString().trimmed();
        if (!serverErr.isEmpty() || reply->error() != QNetworkReply::NoError) {
            if (!serverErr.isEmpty()) {
                setError(serverErr);
            }
            finishAbPull();
            return;
        }

        const QString guid = obj.value(QStringLiteral("guid")).toString();
        if (guid.isEmpty()) {
            finishAbPull();
            return;
        }

        m_LegacyAbMode = false;
        m_PersonalAbGuid = guid;
        m_AddressBookProfiles.clear();
        QVariantMap personal;
        personal.insert(QStringLiteral("guid"), guid);
        personal.insert(QStringLiteral("name"), tr("Personal Address Book"));
        personal.insert(QStringLiteral("owner"), m_Username);
        personal.insert(QStringLiteral("rule"), 3);
        personal.insert(QStringLiteral("readOnly"), false);
        personal.insert(QStringLiteral("shared"), false);
        m_AddressBookProfiles.append(personal);
        if (m_CurrentAbGuid.isEmpty() || m_CurrentAbGuid == QStringLiteral("personal")) {
            m_CurrentAbGuid = guid;
        }

        pullAbSettings();
        pullSharedProfiles(1);
        pullAbContentForProfile(guid);
        finishAbPull();
    });
}

void RustDeskApiManager::pullAbSettings()
{
    m_PendingAbFetches++;
    QNetworkRequest req = makeRequest(QStringLiteral("/api/ab/settings"), true, true);
    req.setTransferTimeout(10000);
    QNetworkReply* reply = m_Nam->post(req, QByteArray());
    connect(reply, &QNetworkReply::finished, this, [this, reply]() {
        reply->deleteLater();
        m_PendingAbFetches = qMax(0, m_PendingAbFetches - 1);
        if (reply->error() == QNetworkReply::NoError) {
            const QJsonObject obj = QJsonDocument::fromJson(reply->readAll()).object();
            if (obj.contains(QStringLiteral("max_peer_one_ab"))) {
                m_MaxPeersLimit = obj.value(QStringLiteral("max_peer_one_ab")).toInt(0);
            }
        }
        finishAbPull();
    });
}

void RustDeskApiManager::pullSharedProfiles(int page)
{
    m_PendingAbFetches++;
    const QString path = QStringLiteral("/api/ab/shared/profiles?current=%1&pageSize=%2").arg(page).arg(AB_PAGE_SIZE);
    QNetworkRequest req = makeRequest(path, true, true);
    req.setTransferTimeout(12000);
    QNetworkReply* reply = m_Nam->post(req, QByteArray());
    connect(reply, &QNetworkReply::finished, this, [this, reply, page]() {
        reply->deleteLater();
        m_PendingAbFetches = qMax(0, m_PendingAbFetches - 1);

        const int httpCode = reply->attribute(QNetworkRequest::HttpStatusCodeAttribute).toInt();
        if (httpCode == 404 || reply->error() != QNetworkReply::NoError) {
            finishAbPull();
            return;
        }
        const QJsonObject obj = QJsonDocument::fromJson(reply->readAll()).object();
        const int total = obj.value(QStringLiteral("total")).toInt(0);
        const QJsonArray arr = obj.value(QStringLiteral("data")).toArray();
        for (const QJsonValue& v : arr) {
            const QJsonObject p = v.toObject();
            const QString guid = p.value(QStringLiteral("guid")).toString();
            if (guid.isEmpty() || guid == m_PersonalAbGuid) {
                continue;
            }
            const int rule = p.value(QStringLiteral("rule")).toInt(1);
            QVariantMap prof;
            prof.insert(QStringLiteral("guid"), guid);
            prof.insert(QStringLiteral("name"), p.value(QStringLiteral("name")).toString(guid));
            prof.insert(QStringLiteral("owner"), p.value(QStringLiteral("owner")).toString());
            prof.insert(QStringLiteral("note"), p.value(QStringLiteral("note")).toString());
            prof.insert(QStringLiteral("rule"), rule);
            prof.insert(QStringLiteral("readOnly"), rule <= 1);
            prof.insert(QStringLiteral("shared"), true);
            m_AddressBookProfiles.append(prof);
            pullAbContentForProfile(guid);
        }
        if (page * AB_PAGE_SIZE < total && !arr.isEmpty()) {
            pullSharedProfiles(page + 1);
        }
        finishAbPull();
    });
}

void RustDeskApiManager::pullAbContentForProfile(const QString& guid)
{
    pullAbPeersPage(guid, 1, QVariantList());
    pullAbTags(guid);
}

void RustDeskApiManager::pullAbPeersPage(const QString& guid, int page, const QVariantList& accumulated)
{
    m_PendingAbFetches++;
    const QString path = QStringLiteral("/api/ab/peers?current=%1&pageSize=%2&ab=%3")
                             .arg(page)
                             .arg(AB_PAGE_SIZE)
                             .arg(QString::fromUtf8(QUrl::toPercentEncoding(guid)));
    QNetworkRequest req = makeRequest(path, true, true);
    req.setTransferTimeout(12000);
    QNetworkReply* reply = m_Nam->post(req, QByteArray());
    connect(reply, &QNetworkReply::finished, this, [this, reply, guid, page, accumulated]() {
        reply->deleteLater();
        m_PendingAbFetches = qMax(0, m_PendingAbFetches - 1);

        const int httpCode = reply->attribute(QNetworkRequest::HttpStatusCodeAttribute).toInt();
        if (httpCode == 401) {
            finishAbPull();
            resetSession(true, tr("Session expired. Please sign in again."));
            return;
        }

        const QJsonObject obj = QJsonDocument::fromJson(reply->readAll()).object();
        const QString serverErr = obj.value(QStringLiteral("error")).toString().trimmed();
        if (!serverErr.isEmpty() || reply->error() != QNetworkReply::NoError) {
            finishAbPull();
            return;
        }

        QVariantList next = accumulated;
        const int total = obj.value(QStringLiteral("total")).toInt(0);
        const QJsonArray arr = obj.value(QStringLiteral("data")).toArray();
        const bool ro = isAbReadOnly(guid);
        for (const QJsonValue& v : arr) {
            const QJsonObject p = v.toObject();
            const QString pid = SunlightNetworkManager::normalizePeerId(p.value(QStringLiteral("id")).toString());
            if (pid.isEmpty()) {
                continue;
            }
            QStringList tags;
            const QJsonArray tagArr = p.value(QStringLiteral("tags")).toArray();
            for (const QJsonValue& tv : tagArr) {
                const QString ts = tv.toString().trimmed();
                if (!ts.isEmpty()) {
                    tags.append(ts);
                }
            }
            QVariantMap m;
            m.insert(QStringLiteral("id"), pid);
            m.insert(QStringLiteral("alias"), p.value(QStringLiteral("alias")).toString());
            m.insert(QStringLiteral("hostname"), p.value(QStringLiteral("hostname")).toString());
            m.insert(QStringLiteral("username"), p.value(QStringLiteral("username")).toString());
            m.insert(QStringLiteral("platform"), p.value(QStringLiteral("platform")).toString());
            m.insert(QStringLiteral("note"), p.value(QStringLiteral("note")).toString());
            m.insert(QStringLiteral("loginName"), p.value(QStringLiteral("loginName")).toString());
            m.insert(QStringLiteral("deviceGroupName"), p.value(QStringLiteral("device_group_name")).toString());
            m.insert(QStringLiteral("tags"), tags);
            m.insert(QStringLiteral("abGuid"), guid);
            m.insert(QStringLiteral("source"), QStringLiteral("ab"));
            m.insert(QStringLiteral("readOnly"), ro);
            next.append(m);
        }

        if (page * AB_PAGE_SIZE < total && !arr.isEmpty()) {
            pullAbPeersPage(guid, page + 1, next);
        } else {
            m_AbCaches[guid].peers = next;
        }
        finishAbPull();
    });
}

void RustDeskApiManager::pullAbTags(const QString& guid)
{
    m_PendingAbFetches++;
    const QString path = QStringLiteral("/api/ab/tags/%1").arg(QString::fromUtf8(QUrl::toPercentEncoding(guid)));
    QNetworkRequest req = makeRequest(path, true, true);
    req.setTransferTimeout(12000);
    QNetworkReply* reply = m_Nam->post(req, QByteArray());
    connect(reply, &QNetworkReply::finished, this, [this, reply, guid]() {
        reply->deleteLater();
        m_PendingAbFetches = qMax(0, m_PendingAbFetches - 1);

        const int httpCode = reply->attribute(QNetworkRequest::HttpStatusCodeAttribute).toInt();
        if (httpCode == 401) {
            finishAbPull();
            resetSession(true, tr("Session expired. Please sign in again."));
            return;
        }
        if (reply->error() != QNetworkReply::NoError) {
            finishAbPull();
            return;
        }

        const QJsonDocument doc = QJsonDocument::fromJson(reply->readAll());
        QVariantList tags;
        if (doc.isArray()) {
            const QJsonArray arr = doc.array();
            for (const QJsonValue& v : arr) {
                const QJsonObject t = v.toObject();
                const QString name = t.value(QStringLiteral("name")).toString().trimmed();
                if (name.isEmpty()) {
                    continue;
                }
                const qint64 argb = static_cast<qint64>(t.value(QStringLiteral("color")).toDouble(0xFF2196F3));
                QColor c(QRgb(static_cast<quint32>(argb)));
                QVariantMap tm;
                tm.insert(QStringLiteral("name"), name);
                tm.insert(QStringLiteral("color"), argb);
                tm.insert(QStringLiteral("colorHex"), c.isValid() ? c.name() : QStringLiteral("#4aa8ff"));
                tags.append(tm);
            }
        }
        m_AbCaches[guid].tags = tags;
        finishAbPull();
    });
}

void RustDeskApiManager::pullLegacyAb()
{
    m_PendingAbFetches++;
    QNetworkRequest req = makeRequest(QStringLiteral("/api/ab"), true, false);
    req.setRawHeader("Accept-Encoding", "gzip");
    req.setTransferTimeout(12000);
    QNetworkReply* reply = m_Nam->get(req);
    connect(reply, &QNetworkReply::finished, this, [this, reply]() {
        reply->deleteLater();
        m_PendingAbFetches = qMax(0, m_PendingAbFetches - 1);

        const int httpCode = reply->attribute(QNetworkRequest::HttpStatusCodeAttribute).toInt();
        if (httpCode == 401) {
            finishAbPull();
            resetSession(true, tr("Session expired. Please sign in again."));
            return;
        }

        const QByteArray raw = reply->readAll().trimmed();
        if (raw.isEmpty() || raw.compare("null", Qt::CaseInsensitive) == 0) {
            m_AbCaches[QStringLiteral("personal")] = AbCache{};
            finishAbPull();
            return;
        }

        const QJsonObject top = QJsonDocument::fromJson(raw).object();
        const QString serverErr = top.value(QStringLiteral("error")).toString().trimmed();
        if (!serverErr.isEmpty() || reply->error() != QNetworkReply::NoError) {
            if (!serverErr.isEmpty()) {
                setError(serverErr);
            }
            finishAbPull();
            return;
        }

        if (top.contains(QStringLiteral("licensed_devices"))) {
            m_MaxPeersLimit = top.value(QStringLiteral("licensed_devices")).toInt(0);
        }

        const QString dataStr = top.value(QStringLiteral("data")).toString();
        const QJsonObject dataObj = QJsonDocument::fromJson(dataStr.toUtf8()).object();

        const QString tagColorsStr = dataObj.value(QStringLiteral("tag_colors")).toString();
        const QJsonObject tagColorsObj = QJsonDocument::fromJson(tagColorsStr.toUtf8()).object();

        QVariantList tags;
        for (const QJsonValue& tv : dataObj.value(QStringLiteral("tags")).toArray()) {
            const QString name = tv.toString().trimmed();
            if (name.isEmpty()) {
                continue;
            }
            const qint64 argb = static_cast<qint64>(tagColorsObj.value(name).toDouble(0xFF2196F3));
            QColor c(QRgb(static_cast<quint32>(argb)));
            QVariantMap tm;
            tm.insert(QStringLiteral("name"), name);
            tm.insert(QStringLiteral("color"), argb);
            tm.insert(QStringLiteral("colorHex"), c.isValid() ? c.name() : QStringLiteral("#4aa8ff"));
            tags.append(tm);
        }

        QVariantList peers;
        for (const QJsonValue& pv : dataObj.value(QStringLiteral("peers")).toArray()) {
            const QJsonObject p = pv.toObject();
            const QString pid = SunlightNetworkManager::normalizePeerId(p.value(QStringLiteral("id")).toString());
            if (pid.isEmpty()) {
                continue;
            }
            QStringList peerTags;
            for (const QJsonValue& pt : p.value(QStringLiteral("tags")).toArray()) {
                const QString ts = pt.toString().trimmed();
                if (!ts.isEmpty()) {
                    peerTags.append(ts);
                }
            }
            QVariantMap m;
            m.insert(QStringLiteral("id"), pid);
            m.insert(QStringLiteral("alias"), p.value(QStringLiteral("alias")).toString());
            m.insert(QStringLiteral("hostname"), p.value(QStringLiteral("hostname")).toString());
            m.insert(QStringLiteral("username"), p.value(QStringLiteral("username")).toString());
            m.insert(QStringLiteral("platform"), p.value(QStringLiteral("platform")).toString());
            m.insert(QStringLiteral("note"), p.value(QStringLiteral("note")).toString());
            m.insert(QStringLiteral("tags"), peerTags);
            m.insert(QStringLiteral("abGuid"), QStringLiteral("personal"));
            m.insert(QStringLiteral("source"), QStringLiteral("ab"));
            m.insert(QStringLiteral("readOnly"), false);
            peers.append(m);
        }

        AbCache cache;
        cache.peers = peers;
        cache.tags = tags;
        m_AbCaches[QStringLiteral("personal")] = cache;
        finishAbPull();
    });
}

void RustDeskApiManager::pushLegacyAb(const QString& successStatus)
{
    const AbCache cache = m_AbCaches.value(QStringLiteral("personal"));
    QJsonArray tagArr;
    QJsonObject tagColorMap;
    for (const QVariant& tv : cache.tags) {
        const QVariantMap tm = tv.toMap();
        const QString name = tm.value(QStringLiteral("name")).toString();
        tagArr.append(name);
        tagColorMap.insert(name, static_cast<double>(tm.value(QStringLiteral("color")).toLongLong()));
    }

    QJsonArray peerArr;
    for (const QVariant& pv : cache.peers) {
        const QVariantMap pm = pv.toMap();
        QJsonObject po;
        po.insert(QStringLiteral("id"), pm.value(QStringLiteral("id")).toString());
        po.insert(QStringLiteral("alias"), pm.value(QStringLiteral("alias")).toString());
        po.insert(QStringLiteral("hostname"), pm.value(QStringLiteral("hostname")).toString());
        po.insert(QStringLiteral("username"), pm.value(QStringLiteral("username")).toString());
        po.insert(QStringLiteral("platform"), pm.value(QStringLiteral("platform")).toString());
        po.insert(QStringLiteral("note"), pm.value(QStringLiteral("note")).toString());
        po.insert(QStringLiteral("tags"), QJsonArray::fromStringList(pm.value(QStringLiteral("tags")).toStringList()));
        peerArr.append(po);
    }

    QJsonObject inner;
    inner.insert(QStringLiteral("tags"), tagArr);
    inner.insert(QStringLiteral("peers"), peerArr);
    inner.insert(QStringLiteral("tag_colors"), QString::fromUtf8(QJsonDocument(tagColorMap).toJson(QJsonDocument::Compact)));

    QJsonObject outer;
    outer.insert(QStringLiteral("data"), QString::fromUtf8(QJsonDocument(inner).toJson(QJsonDocument::Compact)));

    setBusy(true);
    QNetworkRequest req = makeRequest(QStringLiteral("/api/ab"), true);
    req.setTransferTimeout(12000);
    QNetworkReply* reply = m_Nam->post(req, QJsonDocument(outer).toJson(QJsonDocument::Compact));
    connect(reply, &QNetworkReply::finished, this, [this, reply, successStatus]() {
        reply->deleteLater();
        setBusy(false);
        const int httpCode = reply->attribute(QNetworkRequest::HttpStatusCodeAttribute).toInt();
        if (httpCode == 401) {
            resetSession(true, tr("Session expired. Please sign in again."));
            return;
        }
        const QByteArray raw = reply->readAll().trimmed();
        const QJsonObject obj = QJsonDocument::fromJson(raw).object();
        const QString err = obj.value(QStringLiteral("error")).toString().trimmed();
        if (!err.isEmpty()) {
            setError(err);
            pullPersonalAb();
            return;
        }
        if (httpCode != 200) {
            setError(tr("Failed to update address book (HTTP %1)").arg(httpCode));
            pullPersonalAb();
            return;
        }
        if (!successStatus.isEmpty()) {
            setStatus(successStatus);
        }
        rebuildFilteredDirectory();
    });
}

void RustDeskApiManager::finishAbPull()
{
    if (m_PendingAbFetches > 0) {
        return;
    }
    if (m_CurrentAbGuid.isEmpty() && !m_AddressBookProfiles.isEmpty()) {
        m_CurrentAbGuid = m_AddressBookProfiles.first().toMap().value(QStringLiteral("guid")).toString();
    }
    if (m_PendingGroupFetches == 0) {
        setSyncing(false);
    }
    rebuildFilteredDirectory();
    refreshOnlineStates();
}

void RustDeskApiManager::pullAccessibleDevices()
{
    m_PendingGroupFetches = 2;
    pullDeviceGroupsPage(1, QVariantList());
    pullAccessiblePeersPage(1, QVariantList());
}

void RustDeskApiManager::pullDeviceGroupsPage(int page, const QVariantList& accumulated)
{
    const QString path = QStringLiteral("/api/device-group/accessible?current=%1&pageSize=%2").arg(page).arg(AB_PAGE_SIZE);
    QNetworkRequest req = makeRequest(path, true);
    req.setTransferTimeout(12000);
    QNetworkReply* reply = m_Nam->get(req);
    connect(reply, &QNetworkReply::finished, this, [this, reply, page, accumulated]() {
        reply->deleteLater();

        const int httpCode = reply->attribute(QNetworkRequest::HttpStatusCodeAttribute).toInt();
        if (httpCode == 401) {
            m_PendingGroupFetches = 0;
            setSyncing(m_PendingAbFetches > 0);
            resetSession(true, tr("Session expired. Please sign in again."));
            return;
        }

        if (httpCode == 200) {
            const QJsonObject obj = QJsonDocument::fromJson(reply->readAll()).object();
            QVariantList next = accumulated;
            const int total = obj.value(QStringLiteral("total")).toInt(0);
            const QJsonArray arr = obj.value(QStringLiteral("data")).toArray();
            for (const QJsonValue& v : arr) {
                const QJsonObject g = v.toObject();
                const QString name = g.value(QStringLiteral("name")).toString().trimmed();
                if (!name.isEmpty()) {
                    QVariantMap gm;
                    gm.insert(QStringLiteral("name"), name);
                    next.append(gm);
                }
            }
            if (page * AB_PAGE_SIZE < total && !arr.isEmpty()) {
                pullDeviceGroupsPage(page + 1, next);
                return;
            }
            m_DeviceGroups = next;
        }

        m_PendingGroupFetches = qMax(0, m_PendingGroupFetches - 1);
        if (m_PendingGroupFetches == 0 && m_PendingAbFetches == 0) {
            setSyncing(false);
        }
        rebuildFilteredDirectory();
    });
}

void RustDeskApiManager::pullAccessiblePeersPage(int page, const QVariantList& accumulated)
{
    const QString path = QStringLiteral("/api/peers?current=%1&pageSize=%2&accessible=&status=1")
                             .arg(page)
                             .arg(AB_PAGE_SIZE);
    QNetworkRequest req = makeRequest(path, true);
    req.setTransferTimeout(12000);
    QNetworkReply* reply = m_Nam->get(req);
    connect(reply, &QNetworkReply::finished, this, [this, reply, page, accumulated]() {
        reply->deleteLater();

        const int httpCode = reply->attribute(QNetworkRequest::HttpStatusCodeAttribute).toInt();
        if (httpCode == 401) {
            m_PendingGroupFetches = 0;
            setSyncing(m_PendingAbFetches > 0);
            resetSession(true, tr("Session expired. Please sign in again."));
            return;
        }

        if (httpCode == 200) {
            const QJsonObject obj = QJsonDocument::fromJson(reply->readAll()).object();
            if (obj.value(QStringLiteral("error")).toString().isEmpty()) {
                QVariantList next = accumulated;
                const int total = obj.value(QStringLiteral("total")).toInt(0);
                const QJsonArray arr = obj.value(QStringLiteral("data")).toArray();
                for (const QJsonValue& v : arr) {
                    const QJsonObject p = v.toObject();
                    const QString pid = SunlightNetworkManager::normalizePeerId(p.value(QStringLiteral("id")).toString());
                    if (pid.isEmpty()) {
                        continue;
                    }
                    const QJsonObject info = p.value(QStringLiteral("info")).toObject();
                    const QString rawOs = info.value(QStringLiteral("os")).toString();
                    const QString platform = rawOs.section(QStringLiteral(" / "), 0, 0).trimmed();
                    QVariantMap m;
                    m.insert(QStringLiteral("id"), pid);
                    m.insert(QStringLiteral("alias"), QString());
                    m.insert(QStringLiteral("hostname"), info.value(QStringLiteral("device_name")).toString());
                    m.insert(QStringLiteral("username"), info.value(QStringLiteral("username")).toString());
                    m.insert(QStringLiteral("platform"), platform.isEmpty() ? rawOs : platform);
                    m.insert(QStringLiteral("note"), p.value(QStringLiteral("note")).toString());
                    m.insert(QStringLiteral("loginName"), p.value(QStringLiteral("user_name")).toString());
                    m.insert(QStringLiteral("deviceGroupName"), p.value(QStringLiteral("device_group_name")).toString());
                    m.insert(QStringLiteral("tags"), QStringList());
                    m.insert(QStringLiteral("abGuid"), QString());
                    m.insert(QStringLiteral("source"), QStringLiteral("group"));
                    m.insert(QStringLiteral("readOnly"), true);
                    next.append(m);
                }
                if (page * AB_PAGE_SIZE < total && !arr.isEmpty()) {
                    pullAccessiblePeersPage(page + 1, next);
                    return;
                }
                m_AccessiblePeers = next;
            }
        }

        m_PendingGroupFetches = qMax(0, m_PendingGroupFetches - 1);
        if (m_PendingGroupFetches == 0 && m_PendingAbFetches == 0) {
            setSyncing(false);
        }
        rebuildFilteredDirectory();
        refreshOnlineStates();
    });
}

void RustDeskApiManager::setCurrentAbGuid(const QString& guid)
{
    if (m_CurrentAbGuid != guid) {
        m_CurrentAbGuid = guid;
        m_SelectedTagFilter.clear();
        m_DirectoryPage = 1;
        emit filterChanged();
        rebuildFilteredDirectory();
    }
}

void RustDeskApiManager::setSelectedSourceFilter(const QString& filter)
{
    const QString clean = filter.isEmpty() ? QStringLiteral("all") : filter;
    if (m_SelectedSourceFilter != clean) {
        m_SelectedSourceFilter = clean;
        m_DirectoryPage = 1;
        emit filterChanged();
        rebuildFilteredDirectory();
    }
}

void RustDeskApiManager::setSelectedTagFilter(const QString& tag)
{
    if (m_SelectedTagFilter != tag) {
        m_SelectedTagFilter = tag;
        m_DirectoryPage = 1;
        emit filterChanged();
        rebuildFilteredDirectory();
    }
}

void RustDeskApiManager::setSearchFilter(const QString& query)
{
    if (m_SearchFilter != query) {
        m_SearchFilter = query;
        m_DirectoryPage = 1;
        emit filterChanged();
        rebuildFilteredDirectory();
    }
}

int RustDeskApiManager::directoryPageSize() const
{
    return DIRECTORY_PAGE_SIZE;
}

void RustDeskApiManager::updatePagedDirectorySlice()
{
    const int total = m_FilteredDirectoryPeers.size();
    const int totalPages = qMax(1, (total + DIRECTORY_PAGE_SIZE - 1) / DIRECTORY_PAGE_SIZE);
    const int clampedPage = qBound(1, m_DirectoryPage, totalPages);
    const bool pageMetaChanged = (m_DirectoryPage != clampedPage) || (m_DirectoryTotalPages != totalPages);

    m_DirectoryPage = clampedPage;
    m_DirectoryTotalPages = totalPages;

    QVariantList slice;
    const int start = (m_DirectoryPage - 1) * DIRECTORY_PAGE_SIZE;
    const int end = qMin(total, start + DIRECTORY_PAGE_SIZE);
    slice.reserve(qMax(0, end - start));
    for (int i = start; i < end; ++i) {
        slice.append(m_FilteredDirectoryPeers.at(i));
    }
    m_PagedDirectoryPeers = slice;

    if (pageMetaChanged) {
        emit directoryPageChanged();
    } else {
        // Keep page counter bindings fresh even if totalPages didn't change
        emit directoryPageChanged();
    }
}

void RustDeskApiManager::setDirectoryPage(int page)
{
    const int totalPages = qMax(1, (m_FilteredDirectoryPeers.size() + DIRECTORY_PAGE_SIZE - 1) / DIRECTORY_PAGE_SIZE);
    const int target = qBound(1, page, totalPages);
    if (m_DirectoryPage == target && m_DirectoryTotalPages == totalPages) {
        return;
    }
    m_DirectoryPage = target;
    updatePagedDirectorySlice();
    emit directoryChanged();
}

void RustDeskApiManager::nextDirectoryPage()
{
    setDirectoryPage(m_DirectoryPage + 1);
}

void RustDeskApiManager::prevDirectoryPage()
{
    setDirectoryPage(m_DirectoryPage - 1);
}

void RustDeskApiManager::jumpToDirectoryPage(const QString& pageText)
{
    bool ok = false;
    const int parsed = pageText.trimmed().toInt(&ok);
    if (!ok) {
        return;
    }
    setDirectoryPage(parsed);
}

bool RustDeskApiManager::isPeerPinned(const QString& peerId) const
{
    const QString clean = peerId.trimmed();
    return !clean.isEmpty() && m_PinnedPeerIds.contains(clean);
}

void RustDeskApiManager::togglePinPeer(const QString& peerId)
{
    const QString clean = peerId.trimmed();
    if (clean.isEmpty()) {
        return;
    }
    if (m_PinnedPeerIds.contains(clean)) {
        m_PinnedPeerIds.removeAll(clean);
    } else {
        m_PinnedPeerIds.append(clean);
    }
    savePinnedPeerIds();
    rebuildFilteredDirectory();
}

QVariantMap RustDeskApiManager::profileByGuid(const QString& guid) const
{
    for (const QVariant& v : m_AddressBookProfiles) {
        const QVariantMap m = v.toMap();
        if (m.value(QStringLiteral("guid")).toString() == guid) {
            return m;
        }
    }
    return QVariantMap();
}

bool RustDeskApiManager::isAbReadOnly(const QString& guid) const
{
    const QVariantMap m = profileByGuid(guid);
    return m.value(QStringLiteral("readOnly"), false).toBool();
}

void RustDeskApiManager::rebuildFilteredDirectory()
{
    const AbCache activeCache = m_AbCaches.value(m_CurrentAbGuid);
    m_CurrentAbPeers = activeCache.peers;
    m_CurrentAbTags = activeCache.tags;

    QVariantList combined;
    QSet<QString> seenAbIds;

    if (m_SelectedSourceFilter != QStringLiteral("group")) {
        for (const QVariant& pv : m_CurrentAbPeers) {
            QVariantMap m = pv.toMap();
            const QString id = m.value(QStringLiteral("id")).toString();
            seenAbIds.insert(id);
            combined.append(m);
        }
    }
    if (m_SelectedSourceFilter != QStringLiteral("ab")) {
        for (const QVariant& gv : m_AccessiblePeers) {
            QVariantMap m = gv.toMap();
            const QString id = m.value(QStringLiteral("id")).toString();
            if (m_SelectedSourceFilter == QStringLiteral("all") && seenAbIds.contains(id)) {
                continue;
            }
            combined.append(m);
        }
    }

    const QString q = m_SearchFilter.trimmed().toLower();
    QVariantList filtered;
    for (const QVariant& item : combined) {
        QVariantMap m = item.toMap();
        const QString id = m.value(QStringLiteral("id")).toString();
        const QString alias = m.value(QStringLiteral("alias")).toString();
        const QString hostname = m.value(QStringLiteral("hostname")).toString();
        const QString user = m.value(QStringLiteral("username")).toString();
        const QString group = m.value(QStringLiteral("deviceGroupName")).toString();
        const QString note = m.value(QStringLiteral("note")).toString();
        const QStringList tags = m.value(QStringLiteral("tags")).toStringList();

        if (!m_SelectedTagFilter.isEmpty() && !tags.contains(m_SelectedTagFilter)) {
            continue;
        }
        if (!q.isEmpty()) {
            const bool matched = id.toLower().contains(q) ||
                                 alias.toLower().contains(q) ||
                                 hostname.toLower().contains(q) ||
                                 user.toLower().contains(q) ||
                                 group.toLower().contains(q) ||
                                 note.toLower().contains(q);
            if (!matched) {
                continue;
            }
        }

        const QString bestName = !alias.isEmpty() ? alias : (!hostname.isEmpty() ? hostname : id);
        m.insert(QStringLiteral("displayName"), bestName);
        m.insert(QStringLiteral("pinned"), m_PinnedPeerIds.contains(id));
        if (m_OnlineStates.contains(id)) {
            m.insert(QStringLiteral("onlineKnown"), true);
            m.insert(QStringLiteral("online"), m_OnlineStates.value(id));
        } else {
            m.insert(QStringLiteral("onlineKnown"), false);
            m.insert(QStringLiteral("online"), false);
        }
        filtered.append(m);
    }

    std::stable_sort(filtered.begin(), filtered.end(), [](const QVariant& a, const QVariant& b) {
        const bool aPinned = a.toMap().value(QStringLiteral("pinned"), false).toBool();
        const bool bPinned = b.toMap().value(QStringLiteral("pinned"), false).toBool();
        return aPinned && !bPinned;
    });

    m_FilteredDirectoryPeers = filtered;
    updatePagedDirectorySlice();
    emit directoryChanged();
}

void RustDeskApiManager::refreshOnlineStates()
{
    QStringList ids;
    QSet<QString> dedup;
    for (const QVariant& pv : m_CurrentAbPeers) {
        const QString id = pv.toMap().value(QStringLiteral("id")).toString();
        if (!id.isEmpty() && !dedup.contains(id)) {
            dedup.insert(id);
            ids.append(id);
        }
    }
    for (const QVariant& gv : m_AccessiblePeers) {
        const QString id = gv.toMap().value(QStringLiteral("id")).toString();
        if (!id.isEmpty() && !dedup.contains(id)) {
            dedup.insert(id);
            ids.append(id);
        }
    }
    if (!ids.isEmpty()) {
        SunlightNetworkManager::instance()->queryOnlineStatesAsync(ids);
    }
}

void RustDeskApiManager::addPeerToAddressBook(const QString& abGuid,
                                              const QString& peerId,
                                              const QString& alias,
                                              const QString& note,
                                              const QStringList& tags)
{
    const QString guid = abGuid.isEmpty() ? m_CurrentAbGuid : abGuid;
    const QString normId = SunlightNetworkManager::normalizePeerId(peerId);
    if (normId.isEmpty()) {
        setError(tr("Please enter a valid Peer ID."));
        return;
    }

    if (m_LegacyAbMode) {
        AbCache& cache = m_AbCaches[QStringLiteral("personal")];
        QVariantList nextPeers;
        for (const QVariant& pv : cache.peers) {
            if (pv.toMap().value(QStringLiteral("id")).toString() != normId) {
                nextPeers.append(pv);
            }
        }
        QVariantMap m;
        m.insert(QStringLiteral("id"), normId);
        m.insert(QStringLiteral("alias"), alias.trimmed());
        m.insert(QStringLiteral("note"), note.trimmed());
        m.insert(QStringLiteral("tags"), tags);
        m.insert(QStringLiteral("abGuid"), QStringLiteral("personal"));
        m.insert(QStringLiteral("source"), QStringLiteral("ab"));
        m.insert(QStringLiteral("readOnly"), false);
        nextPeers.append(m);
        cache.peers = nextPeers;
        pushLegacyAb(tr("Added device %1 to address book.").arg(normId));
        return;
    }

    if (guid.isEmpty()) {
        setError(tr("No writable address book selected."));
        return;
    }

    QJsonObject body;
    body.insert(QStringLiteral("id"), normId);
    body.insert(QStringLiteral("alias"), alias.trimmed());
    body.insert(QStringLiteral("note"), note.trimmed());
    body.insert(QStringLiteral("tags"), QJsonArray::fromStringList(tags));

    setBusy(true);
    const QString path = QStringLiteral("/api/ab/peer/add/%1").arg(QString::fromUtf8(QUrl::toPercentEncoding(guid)));
    QNetworkRequest req = makeRequest(path, true);
    req.setTransferTimeout(12000);
    QNetworkReply* reply = m_Nam->post(req, QJsonDocument(body).toJson(QJsonDocument::Compact));
    connect(reply, &QNetworkReply::finished, this, [this, reply, normId]() {
        reply->deleteLater();
        setBusy(false);
        const int httpCode = reply->attribute(QNetworkRequest::HttpStatusCodeAttribute).toInt();
        if (httpCode == 401) {
            resetSession(true, tr("Session expired. Please sign in again."));
            return;
        }
        const QByteArray raw = reply->readAll().trimmed();
        if (httpCode == 200 && raw.isEmpty()) {
            setStatus(tr("Added device %1 to address book.").arg(normId));
            pullPersonalAb();
            return;
        }
        const QJsonObject obj = QJsonDocument::fromJson(raw).object();
        const QString err = obj.value(QStringLiteral("error")).toString().trimmed();
        if (httpCode == 200 && err.isEmpty()) {
            setStatus(tr("Added device %1 to address book.").arg(normId));
            pullPersonalAb();
            return;
        }
        setError(!err.isEmpty() ? err : tr("Failed to add device to address book (HTTP %1).").arg(httpCode));
    });
}

void RustDeskApiManager::updateAddressBookPeer(const QString& abGuid,
                                               const QString& peerId,
                                               const QString& alias,
                                               const QString& note,
                                               const QStringList& tags)
{
    const QString guid = abGuid.isEmpty() ? m_CurrentAbGuid : abGuid;
    const QString normId = SunlightNetworkManager::normalizePeerId(peerId);
    if (normId.isEmpty()) {
        return;
    }

    if (m_LegacyAbMode) {
        AbCache& cache = m_AbCaches[QStringLiteral("personal")];
        QVariantList nextPeers;
        for (const QVariant& pv : cache.peers) {
            QVariantMap m = pv.toMap();
            if (m.value(QStringLiteral("id")).toString() == normId) {
                m.insert(QStringLiteral("alias"), alias.trimmed());
                m.insert(QStringLiteral("note"), note.trimmed());
                m.insert(QStringLiteral("tags"), tags);
            }
            nextPeers.append(m);
        }
        cache.peers = nextPeers;
        pushLegacyAb(tr("Updated device %1.").arg(normId));
        return;
    }

    if (guid.isEmpty()) {
        return;
    }

    QJsonObject body;
    body.insert(QStringLiteral("id"), normId);
    body.insert(QStringLiteral("alias"), alias.trimmed());
    body.insert(QStringLiteral("note"), note.trimmed());
    body.insert(QStringLiteral("tags"), QJsonArray::fromStringList(tags));

    setBusy(true);
    const QString path = QStringLiteral("/api/ab/peer/update/%1").arg(QString::fromUtf8(QUrl::toPercentEncoding(guid)));
    QNetworkRequest req = makeRequest(path, true);
    req.setTransferTimeout(12000);
    QNetworkReply* reply = m_Nam->put(req, QJsonDocument(body).toJson(QJsonDocument::Compact));
    connect(reply, &QNetworkReply::finished, this, [this, reply, normId]() {
        reply->deleteLater();
        setBusy(false);
        const int httpCode = reply->attribute(QNetworkRequest::HttpStatusCodeAttribute).toInt();
        if (httpCode == 401) {
            resetSession(true, tr("Session expired. Please sign in again."));
            return;
        }
        const QByteArray raw = reply->readAll().trimmed();
        const QJsonObject obj = QJsonDocument::fromJson(raw).object();
        const QString err = obj.value(QStringLiteral("error")).toString().trimmed();
        if (httpCode == 200 && (raw.isEmpty() || err.isEmpty())) {
            setStatus(tr("Updated device %1.").arg(normId));
            pullPersonalAb();
            return;
        }
        setError(!err.isEmpty() ? err : tr("Failed to update device (HTTP %1).").arg(httpCode));
    });
}

void RustDeskApiManager::removePeerFromAddressBook(const QString& abGuid, const QString& peerId)
{
    const QString guid = abGuid.isEmpty() ? m_CurrentAbGuid : abGuid;
    const QString normId = SunlightNetworkManager::normalizePeerId(peerId);
    if (normId.isEmpty()) {
        return;
    }

    if (m_LegacyAbMode) {
        AbCache& cache = m_AbCaches[QStringLiteral("personal")];
        QVariantList nextPeers;
        for (const QVariant& pv : cache.peers) {
            if (pv.toMap().value(QStringLiteral("id")).toString() != normId) {
                nextPeers.append(pv);
            }
        }
        cache.peers = nextPeers;
        pushLegacyAb(tr("Removed device %1 from address book.").arg(normId));
        return;
    }

    if (guid.isEmpty()) {
        return;
    }

    QJsonArray ids;
    ids.append(normId);
    setBusy(true);
    const QString path = QStringLiteral("/api/ab/peer/%1").arg(QString::fromUtf8(QUrl::toPercentEncoding(guid)));
    QNetworkRequest req = makeRequest(path, true);
    req.setTransferTimeout(12000);
    QNetworkReply* reply = m_Nam->sendCustomRequest(req, "DELETE", QJsonDocument(ids).toJson(QJsonDocument::Compact));
    connect(reply, &QNetworkReply::finished, this, [this, reply, normId]() {
        reply->deleteLater();
        setBusy(false);
        const int httpCode = reply->attribute(QNetworkRequest::HttpStatusCodeAttribute).toInt();
        if (httpCode == 401) {
            resetSession(true, tr("Session expired. Please sign in again."));
            return;
        }
        const QByteArray raw = reply->readAll().trimmed();
        const QJsonObject obj = QJsonDocument::fromJson(raw).object();
        const QString err = obj.value(QStringLiteral("error")).toString().trimmed();
        if (httpCode == 200 && (raw.isEmpty() || err.isEmpty())) {
            setStatus(tr("Removed device %1 from address book.").arg(normId));
            pullPersonalAb();
            return;
        }
        setError(!err.isEmpty() ? err : tr("Failed to remove device (HTTP %1).").arg(httpCode));
    });
}

void RustDeskApiManager::addTag(const QString& abGuid, const QString& tagName, qint64 argbColor)
{
    const QString guid = abGuid.isEmpty() ? m_CurrentAbGuid : abGuid;
    const QString clean = tagName.trimmed();
    if (clean.isEmpty()) {
        setError(tr("Please enter a tag name."));
        return;
    }

    if (m_LegacyAbMode) {
        AbCache& cache = m_AbCaches[QStringLiteral("personal")];
        QColor c(QRgb(static_cast<quint32>(argbColor)));
        QVariantMap tm;
        tm.insert(QStringLiteral("name"), clean);
        tm.insert(QStringLiteral("color"), argbColor);
        tm.insert(QStringLiteral("colorHex"), c.isValid() ? c.name() : QStringLiteral("#4aa8ff"));
        cache.tags.append(tm);
        pushLegacyAb(tr("Added tag '%1'.").arg(clean));
        return;
    }

    if (guid.isEmpty()) {
        return;
    }

    QJsonObject body;
    body.insert(QStringLiteral("name"), clean);
    body.insert(QStringLiteral("color"), static_cast<double>(argbColor));

    setBusy(true);
    const QString path = QStringLiteral("/api/ab/tag/add/%1").arg(QString::fromUtf8(QUrl::toPercentEncoding(guid)));
    QNetworkRequest req = makeRequest(path, true);
    req.setTransferTimeout(12000);
    QNetworkReply* reply = m_Nam->post(req, QJsonDocument(body).toJson(QJsonDocument::Compact));
    connect(reply, &QNetworkReply::finished, this, [this, reply, clean]() {
        reply->deleteLater();
        setBusy(false);
        const int httpCode = reply->attribute(QNetworkRequest::HttpStatusCodeAttribute).toInt();
        if (httpCode == 401) {
            resetSession(true, tr("Session expired. Please sign in again."));
            return;
        }
        const QByteArray raw = reply->readAll().trimmed();
        const QJsonObject obj = QJsonDocument::fromJson(raw).object();
        const QString err = obj.value(QStringLiteral("error")).toString().trimmed();
        if (httpCode == 200 && (raw.isEmpty() || err.isEmpty())) {
            setStatus(tr("Added tag '%1'.").arg(clean));
            pullPersonalAb();
            return;
        }
        setError(!err.isEmpty() ? err : tr("Failed to add tag (HTTP %1).").arg(httpCode));
    });
}

void RustDeskApiManager::renameTag(const QString& abGuid, const QString& oldName, const QString& newName)
{
    const QString guid = abGuid.isEmpty() ? m_CurrentAbGuid : abGuid;
    const QString oldClean = oldName.trimmed();
    const QString newClean = newName.trimmed();
    if (oldClean.isEmpty() || newClean.isEmpty() || oldClean == newClean) {
        return;
    }

    if (m_LegacyAbMode) {
        AbCache& cache = m_AbCaches[QStringLiteral("personal")];
        QVariantList nextTags;
        for (const QVariant& tv : cache.tags) {
            QVariantMap tm = tv.toMap();
            if (tm.value(QStringLiteral("name")).toString() == oldClean) {
                tm.insert(QStringLiteral("name"), newClean);
            }
            nextTags.append(tm);
        }
        cache.tags = nextTags;
        QVariantList nextPeers;
        for (const QVariant& pv : cache.peers) {
            QVariantMap pm = pv.toMap();
            QStringList tags = pm.value(QStringLiteral("tags")).toStringList();
            tags.replaceInStrings(oldClean, newClean);
            pm.insert(QStringLiteral("tags"), tags);
            nextPeers.append(pm);
        }
        cache.peers = nextPeers;
        pushLegacyAb(tr("Renamed tag to '%1'.").arg(newClean));
        return;
    }

    if (guid.isEmpty()) {
        return;
    }

    QJsonObject body;
    body.insert(QStringLiteral("old"), oldClean);
    body.insert(QStringLiteral("new"), newClean);

    setBusy(true);
    const QString path = QStringLiteral("/api/ab/tag/rename/%1").arg(QString::fromUtf8(QUrl::toPercentEncoding(guid)));
    QNetworkRequest req = makeRequest(path, true);
    req.setTransferTimeout(12000);
    QNetworkReply* reply = m_Nam->put(req, QJsonDocument(body).toJson(QJsonDocument::Compact));
    connect(reply, &QNetworkReply::finished, this, [this, reply, newClean]() {
        reply->deleteLater();
        setBusy(false);
        const int httpCode = reply->attribute(QNetworkRequest::HttpStatusCodeAttribute).toInt();
        if (httpCode == 401) {
            resetSession(true, tr("Session expired. Please sign in again."));
            return;
        }
        const QByteArray raw = reply->readAll().trimmed();
        const QJsonObject obj = QJsonDocument::fromJson(raw).object();
        const QString err = obj.value(QStringLiteral("error")).toString().trimmed();
        if (httpCode == 200 && (raw.isEmpty() || err.isEmpty())) {
            setStatus(tr("Renamed tag to '%1'.").arg(newClean));
            pullPersonalAb();
            return;
        }
        setError(!err.isEmpty() ? err : tr("Failed to rename tag (HTTP %1).").arg(httpCode));
    });
}

void RustDeskApiManager::deleteTag(const QString& abGuid, const QString& tagName)
{
    const QString guid = abGuid.isEmpty() ? m_CurrentAbGuid : abGuid;
    const QString clean = tagName.trimmed();
    if (clean.isEmpty()) {
        return;
    }

    if (m_LegacyAbMode) {
        AbCache& cache = m_AbCaches[QStringLiteral("personal")];
        QVariantList nextTags;
        for (const QVariant& tv : cache.tags) {
            if (tv.toMap().value(QStringLiteral("name")).toString() != clean) {
                nextTags.append(tv);
            }
        }
        cache.tags = nextTags;
        QVariantList nextPeers;
        for (const QVariant& pv : cache.peers) {
            QVariantMap pm = pv.toMap();
            QStringList tags = pm.value(QStringLiteral("tags")).toStringList();
            tags.removeAll(clean);
            pm.insert(QStringLiteral("tags"), tags);
            nextPeers.append(pm);
        }
        cache.peers = nextPeers;
        if (m_SelectedTagFilter == clean) {
            m_SelectedTagFilter.clear();
            emit filterChanged();
        }
        pushLegacyAb(tr("Deleted tag '%1'.").arg(clean));
        return;
    }

    if (guid.isEmpty()) {
        return;
    }

    QJsonArray arr;
    arr.append(clean);
    setBusy(true);
    const QString path = QStringLiteral("/api/ab/tag/%1").arg(QString::fromUtf8(QUrl::toPercentEncoding(guid)));
    QNetworkRequest req = makeRequest(path, true);
    req.setTransferTimeout(12000);
    QNetworkReply* reply = m_Nam->sendCustomRequest(req, "DELETE", QJsonDocument(arr).toJson(QJsonDocument::Compact));
    connect(reply, &QNetworkReply::finished, this, [this, reply, clean]() {
        reply->deleteLater();
        setBusy(false);
        const int httpCode = reply->attribute(QNetworkRequest::HttpStatusCodeAttribute).toInt();
        if (httpCode == 401) {
            resetSession(true, tr("Session expired. Please sign in again."));
            return;
        }
        const QByteArray raw = reply->readAll().trimmed();
        const QJsonObject obj = QJsonDocument::fromJson(raw).object();
        const QString err = obj.value(QStringLiteral("error")).toString().trimmed();
        if (httpCode == 200 && (raw.isEmpty() || err.isEmpty())) {
            if (m_SelectedTagFilter == clean) {
                m_SelectedTagFilter.clear();
                emit filterChanged();
            }
            setStatus(tr("Deleted tag '%1'.").arg(clean));
            pullPersonalAb();
            return;
        }
        setError(!err.isEmpty() ? err : tr("Failed to delete tag (HTTP %1).").arg(httpCode));
    });
}

void RustDeskApiManager::uploadHostSysinfoIfNeeded(bool force)
{
    const QString base = baseApiUrl();
    if (base.isEmpty() || isPublicRustDeskApi(base)) {
        return;
    }
    if (!force && m_SysinfoUploaded && m_SysinfoApiUrl == base) {
        return;
    }
    SunlightNetworkManager* net = SunlightNetworkManager::instance();
    if (net->peerIdRaw().isEmpty() || net->deviceUuidB64().isEmpty()) {
        return;
    }

    QJsonObject body;
    body.insert(QStringLiteral("id"), net->peerIdRaw());
    body.insert(QStringLiteral("uuid"), net->deviceUuidB64());
    body.insert(QStringLiteral("version"), QCoreApplication::applicationVersion().isEmpty()
                                         ? QStringLiteral("0.2.0")
                                         : QCoreApplication::applicationVersion());
    body.insert(QStringLiteral("cpu"), QSysInfo::currentCpuArchitecture());
    body.insert(QStringLiteral("memory"), QString());
    body.insert(QStringLiteral("os"), QStringLiteral("%1 / %2").arg(localOsTag(), QSysInfo::prettyProductName()));
    body.insert(QStringLiteral("hostname"), QHostInfo::localHostName());
    body.insert(QStringLiteral("username"), qEnvironmentVariable("USERNAME", qEnvironmentVariable("USER")));

    // Host device sysinfo requires NO user login or Authorization header
    QNetworkRequest req = makeRequest(QStringLiteral("/api/sysinfo"), false);
    req.setTransferTimeout(10000);
    QNetworkReply* reply = m_Nam->post(req, QJsonDocument(body).toJson(QJsonDocument::Compact));
    connect(reply, &QNetworkReply::finished, this, [this, reply, base]() {
        reply->deleteLater();
        const QString text = QString::fromUtf8(reply->readAll()).trimmed();
        if (reply->error() == QNetworkReply::NoError && text == QStringLiteral("SYSINFO_UPDATED")) {
            m_SysinfoUploaded = true;
            m_SysinfoApiUrl = base;
        }
    });
}

void RustDeskApiManager::sendHostHeartbeat()
{
    const QString base = baseApiUrl();
    if (base.isEmpty() || isPublicRustDeskApi(base)) {
        return;
    }
    SunlightNetworkManager* net = SunlightNetworkManager::instance();
    if (!net->hostPublished() || net->peerIdRaw().isEmpty() || net->deviceUuidB64().isEmpty()) {
        return;
    }

    QJsonObject body;
    body.insert(QStringLiteral("id"), net->peerIdRaw());
    body.insert(QStringLiteral("uuid"), net->deviceUuidB64());
    body.insert(QStringLiteral("ver"), 1005003);
    body.insert(QStringLiteral("modified_at"), 0);

    // Host device heartbeat requires NO user login or Authorization header
    QNetworkRequest req = makeRequest(QStringLiteral("/api/heartbeat"), false);
    req.setTransferTimeout(10000);
    QNetworkReply* reply = m_Nam->post(req, QJsonDocument(body).toJson(QJsonDocument::Compact));
    connect(reply, &QNetworkReply::finished, this, [this, reply]() {
        reply->deleteLater();
        if (reply->error() != QNetworkReply::NoError) {
            return;
        }
        const QJsonObject obj = QJsonDocument::fromJson(reply->readAll()).object();
        if (obj.value(QStringLiteral("sysinfo")).toBool(false)) {
            uploadHostSysinfoIfNeeded(true);
        }
    });
}
