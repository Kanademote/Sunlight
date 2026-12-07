QT -= core gui

TARGET = sunlight-host-svc
TEMPLATE = app
CONFIG += console c++17
CONFIG -= app_bundle

include(../globaldefs.pri)

DEFINES += UNICODE _UNICODE WIN32_LEAN_AND_MEAN NOMINMAX

LIBS += -ladvapi32 -lwtsapi32 -lshell32 -luser32

SOURCES += main.cpp
