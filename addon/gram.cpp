// gram's fcitx5 add-on.
//
// A thin module with no gram logic. It does three jobs for the gram daemon:
//
//   1. Report whether gram's keys can be caught in the focused input context.
//   2. Catch armed keys in their input context and send them to the daemon.
//      Keep repeats of a caught Undo in that context until Z is released.
//   3. Commit text the daemon sends, replacing the field's selection. Chromium
//      and Electron fields have no AT-SPI editing, so this is how gram writes
//      there. The add-on checks the input context, text and selection before
//      it sends the edit to the app.
//
// The D-Bus interface is documented in docs/addon-dbus.md. Keep both in step.

#include <algorithm>
#include <cstdint>
#include <ctime>
#include <memory>
#include <optional>
#include <string>
#include <string_view>
#include <utility>
#include <vector>

#include <dbus_public.h>
#include <fcitx-utils/dbus/objectvtable.h>
#include <fcitx-utils/dbus/servicewatcher.h>
#include <fcitx-utils/event.h>
#include <fcitx-utils/key.h>
#include <fcitx-utils/log.h>
#include <fcitx-utils/utf8.h>
#include <fcitx/addonfactory.h>
#include <fcitx/addonmanager.h>
#include <fcitx/event.h>
#include <fcitx/inputcontext.h>
#include <fcitx/inputpanel.h>
#include <fcitx/instance.h>

#ifndef GRAM_ADDON_VERSION
#error "GRAM_ADDON_VERSION must come from addon/VERSION"
#endif

namespace {

constexpr char kService[] = "org.gram.Addon";
constexpr char kDaemon[] = "org.gram.Gram";
constexpr char kPath[] = "/org/gram/Addon";
constexpr char kInterface[] = "org.gram.Addon3";

// The keys gram can ask for. The names are the D-Bus vocabulary.
enum class GramKey : unsigned {
    Enter = 1u << 0,
    ShiftEnter = 1u << 1,
    Tab = 1u << 2,
    Escape = 1u << 3,
    Undo = 1u << 4,
};

const char *keyName(GramKey key) {
    switch (key) {
    case GramKey::Enter:
        return "enter";
    case GramKey::ShiftEnter:
        return "shift-enter";
    case GramKey::Tab:
        return "tab";
    case GramKey::Escape:
        return "escape";
    case GramKey::Undo:
        return "undo";
    }
    return "";
}

std::optional<GramKey> parseKey(const std::string &name) {
    for (auto key : {GramKey::Enter, GramKey::ShiftEnter, GramKey::Tab,
                     GramKey::Escape, GramKey::Undo}) {
        if (name == keyName(key)) {
            return key;
        }
    }
    return std::nullopt;
}

bool isZ(const fcitx::Key &key) {
    return key.sym() == FcitxKey_z || key.sym() == FcitxKey_Z;
}

std::optional<GramKey> classify(const fcitx::Key &key) {
    using fcitx::KeyState;
    // check() compares the key symbol and the exact modifier set, so
    // Ctrl+Shift+Z (redo) and Ctrl+Enter are never mistaken for gram's keys.
    if (key.check(FcitxKey_Return) || key.check(FcitxKey_KP_Enter)) {
        return GramKey::Enter;
    }
    if (key.check(FcitxKey_Return, KeyState::Shift) ||
        key.check(FcitxKey_KP_Enter, KeyState::Shift)) {
        return GramKey::ShiftEnter;
    }
    if (key.check(FcitxKey_Tab)) {
        return GramKey::Tab;
    }
    if (key.check(FcitxKey_Escape)) {
        return GramKey::Escape;
    }
    // Include modifiers that Key::check ignores, such as AltGr.
    const auto modifiers = key.states() &
        fcitx::KeyStates{KeyState::SimpleMask, KeyState::Mod5, KeyState::Hyper2};
    if (isZ(key) && modifiers == KeyState::Ctrl) {
        return GramKey::Undo;
    }
    return std::nullopt;
}

// The name the daemon uses for an input context, so it can arm the one it checked.
std::string contextName(const fcitx::ICUUID &uuid) {
    static constexpr char kHex[] = "0123456789abcdef";
    std::string name;
    for (const auto byte : uuid) {
        name += kHex[byte >> 4];
        name += kHex[byte & 0xf];
    }
    return name;
}

// An input context gram may catch keys in: focused, and not a password or
// sensitive field.
fcitx::InputContext *safeFocusedContext(fcitx::Instance *instance,
                                        std::string &reason) {
    auto *context = instance->lastFocusedInputContext();
    if (!context || !context->hasFocus()) {
        reason = "no focused input context";
        return nullptr;
    }
    if (context->capabilityFlags() & fcitx::CapabilityFlag::PasswordOrSensitive) {
        reason = "sensitive input context";
        return nullptr;
    }
    return context;
}

// The most text one Commit may carry. Chromium shows gram at most about 4000
// bytes, so a Commit is never near this.
constexpr size_t kMaxCommitBytes = 64 * 1024;

using Result = fcitx::dbus::DBusStruct<bool, std::string>;
using WriteResult = fcitx::dbus::DBusStruct<uint64_t, std::string>;
using Context = fcitx::dbus::DBusStruct<bool, std::string, bool, bool, uint32_t,
                                       uint32_t>;

std::string_view characters(std::string_view text, size_t start, size_t count) {
    const auto first = fcitx::utf8::ncharByteLength(text.begin(), start);
    const auto length = fcitx::utf8::ncharByteLength(text.begin() + first, count);
    return text.substr(first, length);
}

constexpr std::string_view kEmbeddedObject = "\xef\xbf\xbc"; // U+FFFC

// AT-SPI positions count characters from the start of the field. The frontend
// may send a shorter window. Align the two windows at the requested selection
// and compare all common text, including the characters to be deleted.
//
// In rich contenteditable fields, AT-SPI replaces inline child elements with
// U+FFFC while SurroundingText sends the flattened plain text, and multi-block
// editors (<p>/<div> children) expose one block node via AT-SPI while
// SurroundingText sends the whole editor separated by '\n'. When U+FFFC is
// present in `expected`, compare the contiguous non-U+FFFC segment around
// `[from, to]` aligned at the selection and refuse to overwrite U+FFFC. When
// SurroundingText holds more than the active block, match the block aligned at
// the selection only on '\n' block boundaries.
bool matches(const fcitx::SurroundingText &surrounding, uint32_t count,
             uint32_t start, uint32_t from, uint32_t to,
             std::string_view expected, bool deletion) {
    const auto cursor = surrounding.cursor();
    const auto anchor = surrounding.anchor();
    const auto [low, high] = std::minmax(cursor, anchor);
    const auto selectionStart = deletion ? to : from;
    if (high - low != to - selectionStart) {
        return false;
    }
    const auto &actual = surrounding.text();
    const size_t actualLen = fcitx::utf8::length(actual);
    const size_t expectedLen = fcitx::utf8::length(expected);
    const size_t expectedEnd = start + expectedLen;
    if (high > actualLen || expectedEnd > count || from < start || to > expectedEnd) {
        return false;
    }
    const size_t localFrom = from - start;
    const size_t localTo = to - start;
    const size_t localSel = selectionStart - start;

    if (expected.find(kEmbeddedObject) == std::string_view::npos) {
        if (low <= selectionStart) {
            const size_t actualStart = selectionStart - low;
            const size_t actualEnd = actualStart + actualLen;
            if (actualEnd <= count && from >= actualStart && to <= actualEnd) {
                const auto first = std::max<size_t>(actualStart, start);
                const auto last = std::min(actualEnd, expectedEnd);
                if (first == last && count != 0) {
                    return false;
                }
                return characters(actual, first - actualStart, last - first) ==
                       characters(expected, first - start, last - first);
            }
        }

        constexpr size_t kClippedSurroundingBytes = 3500;
        const bool clipped = actual.size() >= kClippedSurroundingBytes;
        if (actualLen <= count && !clipped) {
            return false;
        }
        const size_t leftAvail = std::min<size_t>(low, localSel);
        const size_t rightAvail = std::min<size_t>(actualLen - low, expectedLen - localSel);
        if (!clipped && (leftAvail != localSel || rightAvail != expectedLen - localSel)) {
            return false;
        }
        if (localSel - leftAvail > localFrom || localSel + rightAvail < localTo) {
            return false;
        }
        const size_t overlap = leftAvail + rightAvail;
        if (overlap == 0 && count != 0) {
            return false;
        }
        const size_t blockStart = low - leftAvail;
        const size_t blockEnd = low + rightAvail;
        if (start == 0 && leftAvail == localSel && blockStart > 0 &&
            characters(actual, blockStart - 1, 1) != "\n") {
            return false;
        }
        if (expectedEnd == count && rightAvail == expectedLen - localSel &&
            blockEnd < actualLen && characters(actual, blockEnd, 1) != "\n") {
            return false;
        }
        return characters(actual, blockStart, overlap) ==
               characters(expected, localSel - leftAvail, overlap);
    }

    if (characters(expected, localFrom, localTo - localFrom)
            .find(kEmbeddedObject) != std::string_view::npos) {
        return false;
    }
    const size_t fromByte = fcitx::utf8::ncharByteLength(expected.begin(), localFrom);
    const size_t toByte = fcitx::utf8::ncharByteLength(expected.begin(), localTo);
    size_t segStart = 0;
    if (const auto prev = expected.substr(0, fromByte).rfind(kEmbeddedObject);
        prev != std::string_view::npos) {
        segStart = fcitx::utf8::length(expected.substr(0, prev)) + 1;
    }
    size_t segEnd = expectedLen;
    if (const auto next = expected.find(kEmbeddedObject, toByte);
        next != std::string_view::npos) {
        segEnd = fcitx::utf8::length(expected.substr(0, next));
    }

    const size_t leftAvail = std::min<size_t>(low, localSel - segStart);
    const size_t rightAvail = std::min<size_t>(actualLen - low, segEnd - localSel);
    if (localSel - leftAvail > localFrom || localSel + rightAvail < localTo) {
        return false;
    }
    const size_t overlap = leftAvail + rightAvail;
    if (overlap == 0 && count != 0) {
        return false;
    }
    const size_t segActualStart = low - leftAvail;
    const size_t segActualEnd = low + rightAvail;
    if (segStart == 0 && start == 0 && leftAvail == localSel && segActualStart > 0 &&
        characters(actual, segActualStart - 1, 1) != "\n") {
        return false;
    }
    if (segEnd == expectedLen && expectedEnd == count &&
        rightAvail == segEnd - localSel && segActualEnd < actualLen &&
        characters(actual, segActualEnd, 1) != "\n") {
        return false;
    }
    return characters(actual, segActualStart, overlap) ==
           characters(expected, localSel - leftAvail, overlap);
}

class GramAddon : public fcitx::AddonInstance,
                  public fcitx::dbus::ObjectVTable<GramAddon> {
public:
    explicit GramAddon(fcitx::Instance *instance)
        : instance_(instance),
          bus_(instance->addonManager()
                   .addon("dbus", true)
                   ->call<fcitx::IDBusModule::bus>()),
          watcher_(*bus_) {
        if (!bus_->requestName(
                kService, fcitx::Flags<fcitx::dbus::RequestNameFlag>())) {
            FCITX_WARN() << "gram: cannot own " << kService;
        }
        bus_->addObjectVTable(kPath, kInterface, *this);
        ownerWatch_ = watcher_.watchService(
            kDaemon, [this](const std::string &, const std::string &oldOwner,
                            const std::string &newOwner) {
                daemonOwner_ = newOwner;
                daemonOwnerKnown_ = true;
                if (armed_ && armed_->owner == oldOwner) {
                    release();
                }
                if (heldUndo_ && heldUndo_->owner == oldOwner) {
                    heldUndo_.reset();
                }
                if (write_ && write_->owner == oldOwner) {
                    write_.reset();
                }
            });
        keyWatch_ = instance_->watchEvent(
            fcitx::EventType::InputContextKeyEvent,
            fcitx::EventWatcherPhase::PreInputMethod, [this](fcitx::Event &event) {
                onKey(static_cast<fcitx::KeyEvent &>(event));
            });
        focusWatch_ = instance_->watchEvent(
            fcitx::EventType::InputContextFocusOut,
            fcitx::EventWatcherPhase::PreInputMethod, [this](fcitx::Event &event) {
                onFocusOut(static_cast<fcitx::FocusOutEvent &>(event));
            });
        surroundingWatch_ = instance_->watchEvent(
            fcitx::EventType::InputContextSurroundingTextUpdated,
            fcitx::EventWatcherPhase::PreInputMethod, [this](fcitx::Event &event) {
                auto &update = static_cast<fcitx::SurroundingTextUpdatedEvent &>(event);
                if (write_ && update.inputContext()->uuid() == write_->target) {
                    ++write_->revision;
                }
            });
    }

private:
    struct Arming {
        std::string owner;
        unsigned keys;
        fcitx::ICUUID target;
        uint64_t deadline;
    };

    struct HeldUndo {
        std::string owner;
        fcitx::ICUUID target;
        int keycode;
    };

    struct Write {
        std::string owner;
        fcitx::ICUUID target;
        uint64_t token;
        uint64_t revision;
        uint64_t consumedRevision;
    };

    std::string version() { return GRAM_ADDON_VERSION; }

    // Only the daemon's own connection may call. The watcher keeps its unique
    // name current, so the usual answer costs no bus round trip. A unique name is
    // never reused, so a match is safe. Until the watcher has answered (the add-on
    // has only just started, or the watcher's first lookup failed and fcitx5 never
    // retries it), ask the bus directly. That call blocks fcitx5's main loop, so
    // it has a timeout that a loaded machine can meet (a short one once refused
    // the daemon's own writes under load), and a successful answer is remembered
    // so the bus is not asked again. An empty answer (no owner, or the lookup
    // failed) is not remembered and refuses the call. The watcher still replaces
    // the remembered owner, and releases what the old owner armed, when the name
    // changes hands.
    bool authorized(const std::string &sender) {
        if (sender.empty()) {
            return false;
        }
        if (!daemonOwnerKnown_) {
            std::string owner = bus_->serviceOwner(kDaemon, 2'000'000);
            if (owner.empty()) {
                return false;
            }
            daemonOwner_ = std::move(owner);
            daemonOwnerKnown_ = true;
        }
        return sender == daemonOwner_;
    }

    // The health check reveals only whether this field supports key capture.
    bool canCatch() {
        std::string reason;
        return safeFocusedContext(instance_, reason) != nullptr;
    }

    Context focusedContext() {
        if (!authorized(currentMessage()->sender())) {
            return {false, "unauthorized caller", false, false, 0, 0};
        }
        std::string reason;
        auto *context = safeFocusedContext(instance_, reason);
        if (!context) {
            return {false, reason, reason == "sensitive input context", false, 0, 0};
        }
        const auto &surrounding = context->surroundingText();
        if (!surrounding.isValid()) {
            return {true, context->frontend(), true, false, 0, 0};
        }
        const auto anchor = surrounding.anchor();
        const auto cursor = surrounding.cursor();
        const auto [start, end] = std::minmax(anchor, cursor);
        return {true, context->frontend(), true, true, start, end};
    }

    // The context focused now, for ArmIn. Empty when keys cannot be caught in it.
    std::string focusedId() {
        if (!authorized(currentMessage()->sender())) {
            return "";
        }
        std::string reason;
        auto *context = safeFocusedContext(instance_, reason);
        return context ? contextName(context->uuid()) : "";
    }

    // Arm the given keys for the calling daemon, in the context focused now.
    // Replaces any earlier arming. The daemon now calls ArmIn; Arm stays for
    // older daemons.
    Result arm(const std::vector<std::string> &names, uint64_t deadline) {
        return armFocused(nullptr, names, deadline);
    }

    // As Arm, but only if `context` still has the focus. The daemon checks the
    // field between FocusedId and this call, so interception starts as its last
    // step and never in a context it did not check.
    Result armIn(const std::string &context,
                 const std::vector<std::string> &names, uint64_t deadline) {
        return armFocused(&context, names, deadline);
    }

    Result armFocused(const std::string *required,
                      const std::vector<std::string> &names, uint64_t deadline) {
        const auto owner = currentMessage()->sender();
        if (!authorized(owner)) {
            return {false, "unauthorized caller"};
        }
        unsigned keys = 0;
        for (const auto &name : names) {
            const auto key = parseKey(name);
            if (!key) {
                return Result{false, "unknown key"};
            }
            keys |= static_cast<unsigned>(*key);
        }
        armed_.reset();
        if (deadline && fcitx::now(CLOCK_MONOTONIC) >= deadline) {
            return {false, "deadline passed"};
        }
        std::string reason;
        auto *context = safeFocusedContext(instance_, reason);
        if (!context) {
            return Result{false, reason};
        }
        if (required && contextName(context->uuid()) != *required) {
            return Result{false, "focus changed"};
        }
        if (keys == 0) {
            return Result{true, context->frontend()};
        }
        armed_ = Arming{owner, keys, context->uuid(), deadline};
        return Result{true, context->frontend()};
    }

    fcitx::InputContext *writableContext(std::string &reason) const {
        auto *context = safeFocusedContext(instance_, reason);
        if (!context) {
            return nullptr;
        }
        const auto &panel = context->inputPanel();
        if (!panel.clientPreedit().empty() || !panel.preedit().empty()) {
            reason = "composing";
            return nullptr;
        }
        return context;
    }

    WriteResult beginWrite() {
        const auto owner = currentMessage()->sender();
        if (!authorized(owner)) {
            return {0, "unauthorized caller"};
        }
        write_.reset();
        std::string reason;
        auto *context = writableContext(reason);
        if (!context) {
            return {0, reason};
        }
        const bool ready = context->surroundingText().isValid();
        if (!ready && !(context->capabilityFlags() & fcitx::CapabilityFlag::SurroundingText)) {
            return {0, "no surrounding text"};
        }
        // Some editors first send surrounding text when gram selects the edit.
        // Bind the context now, but skip revision 1 if it has no text to check.
        write_ = Write{owner, context->uuid(), ++nextWrite_, 1, ready ? 0u : 1u};
        return {write_->token, ""};
    }

    fcitx::InputContext *writeContext(uint64_t token, std::string &reason) {
        const auto owner = currentMessage()->sender();
        if (!authorized(owner)) {
            reason = "unauthorized caller";
            return nullptr;
        }
        if (!write_ || write_->token != token || write_->owner != owner) {
            reason = "write interrupted";
            return nullptr;
        }
        auto *context = writableContext(reason);
        if (context && context->uuid() != write_->target) {
            reason = "write interrupted";
            return nullptr;
        }
        return context;
    }

    WriteResult writeRevision(uint64_t token) {
        std::string reason;
        if (!writeContext(token, reason)) {
            return {0, reason};
        }
        return {write_->revision, ""};
    }

    Result guardedCommit(uint64_t token, uint64_t revision, uint32_t count,
                         uint32_t start, uint32_t from, uint32_t to,
                         const std::string &expected,
                         const std::string &replacement) {
        std::string reason;
        auto *context = writeContext(token, reason);
        if (!context) {
            return {false, reason};
        }
        if (from > to || expected.size() > kMaxCommitBytes ||
            replacement.size() > kMaxCommitBytes) {
            return {false, "invalid edit"};
        }
        const auto &surrounding = context->surroundingText();
        const bool deletion = replacement.empty();
        if (!surrounding.isValid() || write_->revision < revision ||
            write_->revision <= write_->consumedRevision ||
            !matches(surrounding, count, start, from, to, expected, deletion)) {
            return {false, "surrounding text pending"};
        }
        write_->consumedRevision = write_->revision;
        if (deletion) {
            // Wayland text-input ignores an empty commit. With a collapsed
            // selection at the end of the range, delete in one request.
            const auto length = to - from;
            if (length > 0) {
                context->deleteSurroundingText(-static_cast<int>(length), length);
            }
        } else {
            context->commitString(replacement);
        }
        return {true, ""};
    }

    void disarm() {
        if (armed_ && armed_->owner == currentMessage()->sender()) {
            armed_.reset();
        }
    }

    bool isHeldUndoRepeat(const fcitx::KeyEvent &event, bool repeat) {
        auto *context = event.inputContext();
        const auto key = event.rawKey();
        if (!heldUndo_ || context->uuid() != heldUndo_->target ||
            key.code() != heldUndo_->keycode || (!key.code() && !isZ(key))) {
            return false;
        }
        // A release can arrive after the Control modifier has been cleared.
        // A fresh press also clears the hold if the frontend missed the release.
        if (event.isRelease() || !repeat) {
            heldUndo_.reset();
            return false;
        }
        return context->hasFocus() &&
               !(context->capabilityFlags() & fcitx::CapabilityFlag::PasswordOrSensitive) &&
               classify(key) == GramKey::Undo;
    }

    void onKey(fcitx::KeyEvent &event) {
        auto *context = event.inputContext();
        const auto rawKey = event.rawKey();
        const bool repeat = rawKey.states().test(fcitx::KeyState::Repeat);
        // The daemon can disarm before Undo finishes. Check the held key before
        // interrupting the write or consulting the current capture.
        if (isHeldUndoRepeat(event, repeat)) {
            event.filterAndAccept();
            return;
        }
        if (write_ && !event.isRelease() && context->uuid() == write_->target) {
            write_.reset();
        }
        if (!armed_) {
            return;
        }
        if (armed_->deadline && fcitx::now(CLOCK_MONOTONIC) >= armed_->deadline) {
            armed_.reset();
            return;
        }
        if (event.isRelease()) {
            return;
        }
        if (context->uuid() != armed_->target || !context->hasFocus() ||
            (context->capabilityFlags() &
             fcitx::CapabilityFlag::PasswordOrSensitive)) {
            return;
        }
        const auto key = classify(rawKey);
        if (!key || !(armed_->keys & static_cast<unsigned>(*key)) ||
            (*key == GramKey::Undo && repeat)) {
            return;
        }
        // Swallow the key only if it reached the bus. The daemon decides what
        // it means; a key sent to a daemon that is gone never reaches here.
        auto message = keyCaughtSignal.createSignal();
        message.setDestination(armed_->owner);
        message << std::string(keyName(*key));
        if (message.send()) {
            if (*key == GramKey::Undo) {
                heldUndo_ = HeldUndo{armed_->owner, context->uuid(), rawKey.code()};
            }
            event.filterAndAccept();
        }
    }

    void onFocusOut(fcitx::FocusOutEvent &event) {
        if (heldUndo_ && event.inputContext()->uuid() == heldUndo_->target) {
            heldUndo_.reset();
        }
        if (write_ && event.inputContext()->uuid() == write_->target) {
            write_.reset();
        }
        if (armed_ && event.inputContext()->uuid() == armed_->target) {
            release();
        }
    }

    void release() {
        auto owner = std::move(armed_->owner);
        armed_.reset();
        auto message = disarmedSignal.createSignal();
        message.setDestination(owner);
        message.send();
    }

    FCITX_OBJECT_VTABLE_METHOD(version, "Version", "", "s");
    FCITX_OBJECT_VTABLE_METHOD(canCatch, "CanCatch", "", "b");
    FCITX_OBJECT_VTABLE_METHOD(focusedContext, "FocusedContext", "", "(bsbbuu)");
    FCITX_OBJECT_VTABLE_METHOD(arm, "Arm", "ast", "(bs)");
    FCITX_OBJECT_VTABLE_METHOD(focusedId, "FocusedId", "", "s");
    FCITX_OBJECT_VTABLE_METHOD(armIn, "ArmIn", "sast", "(bs)");
    FCITX_OBJECT_VTABLE_METHOD(beginWrite, "BeginWrite", "", "(ts)");
    FCITX_OBJECT_VTABLE_METHOD(writeRevision, "WriteRevision", "t", "(ts)");
    FCITX_OBJECT_VTABLE_METHOD(guardedCommit, "GuardedCommit", "ttuuuuss", "(bs)");
    FCITX_OBJECT_VTABLE_METHOD(disarm, "Disarm", "", "");
    FCITX_OBJECT_VTABLE_SIGNAL(keyCaught, "KeyCaught", "s");
    FCITX_OBJECT_VTABLE_SIGNAL(disarmed, "Disarmed", "");

    fcitx::Instance *instance_;
    fcitx::dbus::Bus *bus_;
    fcitx::dbus::ServiceWatcher watcher_;
    std::optional<Arming> armed_;
    std::optional<HeldUndo> heldUndo_;
    std::optional<Write> write_;
    uint64_t nextWrite_ = 0;
    // The daemon's unique bus name, from the service watcher.
    std::string daemonOwner_;
    bool daemonOwnerKnown_ = false;
    std::unique_ptr<fcitx::dbus::ServiceWatcherEntry> ownerWatch_;
    std::unique_ptr<fcitx::HandlerTableEntry<fcitx::EventHandler>> keyWatch_;
    std::unique_ptr<fcitx::HandlerTableEntry<fcitx::EventHandler>> focusWatch_;
    std::unique_ptr<fcitx::HandlerTableEntry<fcitx::EventHandler>> surroundingWatch_;
};

class GramAddonFactory : public fcitx::AddonFactory {
    fcitx::AddonInstance *create(fcitx::AddonManager *manager) override {
        return new GramAddon(manager->instance());
    }
};

} // namespace

FCITX_ADDON_FACTORY(GramAddonFactory)
