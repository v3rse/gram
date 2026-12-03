cmake_minimum_required(VERSION 3.20)

file(STRINGS VERSION GRAM_ADDON_VERSION LIMIT_COUNT 1)
# Without this, editing VERSION does not rebuild the library, and the old version
# string stays in it.
set_property(DIRECTORY APPEND PROPERTY CMAKE_CONFIGURE_DEPENDS VERSION)
project(gram_addon VERSION ${GRAM_ADDON_VERSION} LANGUAGES CXX)

find_package(Fcitx5Core 5.1 REQUIRED)
find_package(Fcitx5ModuleDBus REQUIRED)

add_library(gramaddon MODULE gram.cpp)
target_compile_features(gramaddon PRIVATE cxx_std_17)
target_compile_definitions(gramaddon PRIVATE GRAM_ADDON_VERSION="${GRAM_ADDON_VERSION}")
target_link_libraries(gramaddon PRIVATE Fcitx5::Core Fcitx5::Module::DBus)
set_target_properties(gramaddon PROPERTIES LIBRARY_OUTPUT_DIRECTORY ${CMAKE_CURRENT_BINARY_DIR})

# A descriptor that points at the library in the build folder, for trying the
# add-on by hand: copy it to ~/.local/share/fcitx5/addon/gram.conf.
# fcitx5 5.1 accepts an absolute Library path without ".so".
file(GENERATE OUTPUT ${CMAKE_CURRENT_BINARY_DIR}/gram.conf CONTENT
"[Addon]
Name=gram
Type=SharedLibrary
Library=${CMAKE_CURRENT_BINARY_DIR}/libgramaddon
Category=Module
Enabled=True
OnDemand=False

[Addon/Dependencies]
0=dbus
")

install(TARGETS gramaddon LIBRARY DESTINATION lib/fcitx5)
install(FILES gram.conf.in DESTINATION share/fcitx5/addon RENAME gram.conf)
