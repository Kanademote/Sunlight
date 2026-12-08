#include "backend/computermanager.h"
#include "streaming/session.h"

#include <QAbstractListModel>
#include <QSortFilterProxyModel>
#include <QVariantList>

class ComputerModel : public QAbstractListModel
{
    Q_OBJECT
    Q_PROPERTY(int count READ count NOTIFY countChanged)

public:
    enum Roles
    {
        NameRole = Qt::UserRole,
        OnlineRole,
        PairedRole,
        BusyRole,
        WakeableRole,
        StatusUnknownRole,
        ServerSupportedRole,
        DetailsRole,
        SunlightPeerIdRole,
        IsSunlightRemoteRole,
        TransportModeRole,
        TunnelRttRole,
        SourceIndexRole
    };

    explicit ComputerModel(QObject* object = nullptr);

    int count() const { return m_Computers.count(); }

    // Must be called before any QAbstractListModel functions
    Q_INVOKABLE void initialize(ComputerManager* computerManager);

    QVariant data(const QModelIndex &index, int role) const override;

    int rowCount(const QModelIndex &parent) const override;

    virtual QHash<int, QByteArray> roleNames() const override;

    Q_INVOKABLE void deleteComputer(int computerIndex);

    Q_INVOKABLE QString generatePinString();

    Q_INVOKABLE void pairComputer(int computerIndex, QString pin);

    Q_INVOKABLE void testConnectionForComputer(int computerIndex);

    Q_INVOKABLE void wakeComputer(int computerIndex);

    Q_INVOKABLE void renameComputer(int computerIndex, QString name);

    Q_INVOKABLE Session* createSessionForCurrentGame(int computerIndex);

    Q_INVOKABLE QVariantList getConnectionAddressesForComputer(int computerIndex) const;

    Q_INVOKABLE bool hasMultipleConnectionAddresses(int computerIndex) const;

    Q_INVOKABLE bool setActiveAddressForComputer(int computerIndex, QString address, int port);

    // Undo a setActiveAddressForComputer() pin and go back to automatic selection.
    Q_INVOKABLE bool resetToAutomaticAddressForComputer(int computerIndex);

signals:
    void pairingCompleted(QVariant error);
    void connectionTestCompleted(int result, QString blockedPorts);
    void countChanged();

private slots:
    void handleComputerStateChanged(NvComputer* computer);

    void handlePairingCompleted(NvComputer* computer, QString error);

private:
    QVector<NvComputer*> m_Computers;
    ComputerManager* m_ComputerManager;
};

class ComputerFilterModel : public QSortFilterProxyModel
{
    Q_OBJECT
    Q_PROPERTY(bool remoteOnly READ remoteOnly WRITE setRemoteOnly NOTIFY remoteOnlyChanged)
    Q_PROPERTY(int count READ count NOTIFY countChanged)

public:
    explicit ComputerFilterModel(QObject* parent = nullptr);

    bool remoteOnly() const { return m_RemoteOnly; }
    void setRemoteOnly(bool remoteOnly);
    int count() const { return rowCount(); }

signals:
    void remoteOnlyChanged();
    void countChanged();

protected:
    bool filterAcceptsRow(int sourceRow, const QModelIndex& sourceParent) const override;

private:
    bool m_RemoteOnly = false;
};
