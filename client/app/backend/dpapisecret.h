#pragma once

#include <QByteArray>
#include <QString>

#ifdef Q_OS_WIN32
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <Windows.h>
#include <wincrypt.h>
#endif

namespace SunlightSecret {

inline QString protectSecret(const QString& plain)
{
    if (plain.isEmpty()) {
        return QString();
    }
#ifdef Q_OS_WIN32
    const QByteArray utf8 = plain.toUtf8();
    DATA_BLOB inBlob{};
    inBlob.pbData = reinterpret_cast<BYTE*>(const_cast<char*>(utf8.data()));
    inBlob.cbData = static_cast<DWORD>(utf8.size());
    DATA_BLOB outBlob{};
    if (CryptProtectData(&inBlob, L"SunlightSecret", nullptr, nullptr, nullptr,
                         CRYPTPROTECT_UI_FORBIDDEN, &outBlob)) {
        const QByteArray cipher(reinterpret_cast<const char*>(outBlob.pbData),
                                static_cast<int>(outBlob.cbData));
        LocalFree(outBlob.pbData);
        return QStringLiteral("dpapi:") + QString::fromLatin1(cipher.toBase64());
    }
#endif
    return plain;
}

inline QString unprotectSecret(const QString& stored, bool* wasPlaintextLegacy = nullptr)
{
    if (wasPlaintextLegacy) {
        *wasPlaintextLegacy = false;
    }
    if (stored.isEmpty()) {
        return QString();
    }
#ifdef Q_OS_WIN32
    static const QString kPrefix = QStringLiteral("dpapi:");
    if (stored.startsWith(kPrefix)) {
        const QByteArray cipher = QByteArray::fromBase64(stored.mid(kPrefix.size()).toLatin1());
        DATA_BLOB inBlob{};
        inBlob.pbData = reinterpret_cast<BYTE*>(const_cast<char*>(cipher.data()));
        inBlob.cbData = static_cast<DWORD>(cipher.size());
        DATA_BLOB outBlob{};
        if (CryptUnprotectData(&inBlob, nullptr, nullptr, nullptr, nullptr,
                               CRYPTPROTECT_UI_FORBIDDEN, &outBlob)) {
            const QString plain = QString::fromUtf8(reinterpret_cast<const char*>(outBlob.pbData),
                                                    static_cast<int>(outBlob.cbData));
            SecureZeroMemory(outBlob.pbData, outBlob.cbData);
            LocalFree(outBlob.pbData);
            return plain;
        }
        return QString();
    }
    if (wasPlaintextLegacy) {
        *wasPlaintextLegacy = true;
    }
#endif
    return stored;
}

} // namespace SunlightSecret
