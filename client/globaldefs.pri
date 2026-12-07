# Support debug and release builds from command line for CI
CONFIG += debug_and_release

# Ensure symbols are always generated
CONFIG += force_debug_info

# Disable asserts on release builds
CONFIG(release, debug|release) {
    DEFINES += NDEBUG
}

# Enable CFG, EHCont, and CET
*-msvc {
    QMAKE_CFLAGS += -guard:cf -guard:ehcont
    QMAKE_CXXFLAGS += -guard:cf -guard:ehcont
    QMAKE_LFLAGS += -guard:cf -guard:ehcont

    contains(QT_ARCH, x86_64) {
        QMAKE_LFLAGS += -cetcompat
    }
}

# Enable ASan for Linux or macOS
#CONFIG += sanitizer sanitize_address

# Enable ASan for Windows
#QMAKE_CFLAGS += -fsanitize=address
#QMAKE_CXXFLAGS += -fsanitize=address
#QMAKE_LFLAGS += -incremental:no

# Propagate environment variable flags
QMAKE_CFLAGS   += $$(CFLAGS)
QMAKE_CXXFLAGS += $$(CXXFLAGS)
QMAKE_LFLAGS   += $$(LDFLAGS)

# Enable compiler caching (sccache) cleanly on MSVC by switching /Zi -> /Z7
sccache {
    *-msvc {
        QMAKE_CFLAGS -= -Zi -ZI /Zi /ZI
        QMAKE_CXXFLAGS -= -Zi -ZI /Zi /ZI
        QMAKE_CFLAGS_DEBUG -= -Zi -ZI /Zi /ZI
        QMAKE_CXXFLAGS_DEBUG -= -Zi -ZI /Zi /ZI
        QMAKE_CFLAGS_RELEASE_WITH_DEBUGINFO -= -Zi -ZI /Zi /ZI
        QMAKE_CXXFLAGS_RELEASE_WITH_DEBUGINFO -= -Zi -ZI /Zi /ZI
        QMAKE_CFLAGS += -Z7
        QMAKE_CXXFLAGS += -Z7
    }
    QMAKE_CC = sccache $$QMAKE_CC
    QMAKE_CXX = sccache $$QMAKE_CXX
}
