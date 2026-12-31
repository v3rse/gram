// Like gram-macos/examples/ax_fixture.rs, keep a plain NSTextView on the
// AppKit main thread. The parent owns stdin. EOF closes this process.
#import <Cocoa/Cocoa.h>
#import <Carbon/Carbon.h>
#import <ApplicationServices/ApplicationServices.h>
#include <poll.h>
#include <libproc.h>
#include <pwd.h>
#include <sys/stat.h>
#include <unistd.h>

static void stop(NSString *reason) {
    fprintf(stdout, "{\"blocked\":\"%s\"}\n", reason.UTF8String);
    fflush(stdout);
    exit(2);
}

static void guardSession(void) {
    struct passwd *user = getpwuid(getuid());
    struct stat console;
    if (!user ||
        strcmp(user->pw_name, "gramqa") || getuid() == 0 || getuid() != geteuid() ||
        stat("/dev/console", &console) || console.st_uid != getuid())
        stop(@"Missing approved gramqa console.");
    NSDictionary *session = CFBridgingRelease(CGSessionCopyCurrentDictionary());
    if (![session[(__bridge NSString *)kCGSessionUserIDKey] isEqual:@(getuid())] ||
        ![session[(__bridge NSString *)kCGSessionOnConsoleKey] boolValue] ||
        ![session[(__bridge NSString *)kCGSessionLoginDoneKey] boolValue] ||
        [session[@"CGSSessionScreenIsLocked"] boolValue] || IsSecureEventInputEnabled())
        stop(@"Console inactive, locked or secure input enabled.");
    TISInputSourceRef layout = TISCopyCurrentKeyboardInputSource();
    if (!layout) stop(@"Keyboard layout unavailable.");
    NSString *source = (__bridge NSString *)TISGetInputSourceProperty(layout, kTISPropertyInputSourceID);
    BOOL supported = [source isEqual:@"com.apple.keylayout.US"] || [source isEqual:@"com.apple.keylayout.ABC"];
    CFRelease(layout);
    if (!supported) stop(@"Use a disposable session with a US keyboard layout.");
    if (!AXIsProcessTrusted() || !CGPreflightPostEventAccess())
        stop(@"Fixture lacks Accessibility or event posting permission.");
}

static pid_t gram;
static void guardGram(void) {
    struct proc_bsdinfo info;
    if (gram <= 1 || getppid() <= 1 ||
        proc_pidinfo(gram, PROC_PIDTBSDINFO, 0, &info, sizeof info) != sizeof info ||
        info.pbi_ppid != getppid() || info.pbi_uid != getuid() || strcmp(info.pbi_comm, "gram"))
        stop(@"Cannot confirm ownership of the Gram process.");
}

// Only accept an enabled, active key filter from our daemon to this process.
// Do not install a listener or read events from the session.
static BOOL gramCapturesKeys(void) {
    CGEventTapInformation taps[128];
    uint32_t count = 0;
    if (CGGetEventTapList(128, taps, &count) != kCGErrorSuccess || count > 128) return NO;
    for (uint32_t i = 0; i < count; ++i) {
        CGEventTapInformation tap = taps[i];
        if (tap.tappingProcess == gram && tap.processBeingTapped == getpid() &&
            tap.enabled && tap.options == kCGEventTapOptionDefault &&
            (tap.eventsOfInterest & CGEventMaskBit(kCGEventKeyDown))) return YES;
    }
    return NO;
}

static NSWindow *window;
static NSTextView *editor;
static BOOL ready, armed, lostFocus, leakedKey;

static BOOL focused(void) {
    return NSApp.active && window.keyWindow && window.visible &&
        window.firstResponder == editor && editor.window == window &&
        NSWorkspace.sharedWorkspace.frontmostApplication.processIdentifier == getpid();
}

static void guardEditor(void) {
    guardSession();
    guardGram();
    if (lostFocus || !focused()) stop(@"Fixture focus lost.");
}

static void press(NSString *action) {
    // Only Carbon's three registered shortcuts need the session event stream.
    CGKeyCode code;
    CGEventFlags flags = 0;
    BOOL shortcut = NO;
    if ([action isEqual:@"fix"] || [action isEqual:@"review"] || [action isEqual:@"rewrite"]) {
        shortcut = YES;
        code = [action isEqual:@"rewrite"] ? kVK_ANSI_Comma : kVK_ANSI_Period;
        flags = kCGEventFlagMaskControl;
        if ([action isEqual:@"review"]) flags |= kCGEventFlagMaskShift;
    } else if ([action isEqual:@"undo"]) {
        code = kVK_ANSI_Z;
        flags = kCGEventFlagMaskCommand;
    } else if ([action isEqual:@"tab"]) {
        code = kVK_Tab;
    } else if ([action isEqual:@"enter"] || [action isEqual:@"skip"]) {
        code = kVK_Return;
        if ([action isEqual:@"skip"]) flags = kCGEventFlagMaskShift;
    } else {
        stop(@"Unknown fixture key.");
        return;
    }
    for (int down = 1; down >= 0; down--) {
        CGEventRef key = CGEventCreateKeyboardEvent(NULL, code, down);
        if (!key) stop(@"Cannot create key event.");
        CGEventSetFlags(key, flags);
        guardEditor();
        if (!shortcut && down && !gramCapturesKeys())
            stop(@"Gram has no active key capture for this editor. Check existing permissions.");
        if (shortcut) CGEventPost(kCGSessionEventTap, key);
        else CGEventPostToPid(getpid(), key);
        CFRelease(key);
    }
}

static void sendReply(NSDictionary *state) {
    NSData *reply = [NSJSONSerialization dataWithJSONObject:state options:0 error:nil];
    fwrite(reply.bytes, 1, reply.length, stdout);
    puts("");
    fflush(stdout);
}

// AppKit points from the top left of our window, including its title bar.
static NSArray *relativeRect(NSRect frame, NSRect rect) {
    return @[@(NSMinX(rect) - NSMinX(frame)), @(NSMaxY(frame) - NSMaxY(rect)),
             @(NSWidth(rect)), @(NSHeight(rect))];
}

static NSDictionary *reviewGeometry(void) {
    NSRect frame = window.frame;
    NSRect field = [window convertRectToScreen:[editor convertRect:editor.bounds toView:nil]];
    NSRange selection = editor.selectedRange;
    id caret = NSNull.null;
    if (selection.length == 0 && selection.location <= editor.string.length) {
        NSRange actual = NSMakeRange(NSNotFound, 0);
        NSRect rect = [editor firstRectForCharacterRange:selection actualRange:&actual];
        // A valid insertion point can have zero width. Keep out-of-field positions.
        if (actual.location == selection.location && NSHeight(rect) > 0)
            caret = relativeRect(frame, rect);
    }
    return @{@"window": @[@(NSWidth(frame)), @(NSHeight(frame))],
             @"field": relativeRect(frame, field), @"caret": caret};
}

static void answer(void) {
    struct pollfd fd = {STDIN_FILENO, POLLIN, 0};
    if (poll(&fd, 1, 0) <= 0) return;
    char line[2048];
    if (!fgets(line, sizeof line, stdin)) exit(0);
    guardEditor();
    NSData *request = [NSData dataWithBytes:line length:strlen(line)];
    NSDictionary *op = [NSJSONSerialization JSONObjectWithData:request options:0 error:nil];
    if ([op isEqual:@{@"review_geometry": @YES}]) {
        NSDictionary *geometry = reviewGeometry();
        guardEditor();
        sendReply(@{@"pid": @(getpid()), @"window": @(window.windowNumber),
                    @"focused": @YES, @"fixture_pt": geometry});
        return;
    }
    if (op[@"seed"]) {
        leakedKey = NO;
        editor.string = op[@"seed"];
        editor.selectedRange = NSMakeRange([op[@"start"] unsignedIntegerValue],
                                           [op[@"length"] unsignedIntegerValue]);
    } else if (op[@"append"]) {
        [editor insertText:op[@"append"] replacementRange:NSMakeRange(editor.string.length, 0)];
    } else if (op[@"key"]) {
        press(op[@"key"]);
    }
    guardEditor();
    NSRange selection = editor.selectedRange;
    NSDictionary *state = @{@"pid": @(getpid()), @"window": @(window.windowNumber),
                            @"text": editor.string, @"leak": @(leakedKey), @"focused": @YES,
                            @"start": @(selection.location), @"length": @(selection.length)};
    sendReply(state);
}

int main(int argc, const char *argv[]) {
    @autoreleasepool {
        if (argc < 3 || strcmp(argv[1], "--macos-isolated-session")) return 2;
        argc--;
        argv++;
        guardSession();
        if (argc == 2 && !strcmp(argv[1], "preflight")) {
            if ([NSRunningApplication runningApplicationsWithBundleIdentifier:@"io.github.v3rse.gram"].count)
                stop(@"Another Gram instance is running.");
            return 0;
        }
        if (argc != 3) return 2;
        gram = atoi(argv[2]);
        guardGram();
        if (!strcmp(argv[1], "welcome")) {
            // Read only the focused-window attribute of our own fresh Gram child.
            if (NSWorkspace.sharedWorkspace.frontmostApplication.processIdentifier != gram)
                return 1;
            AXUIElementRef app = AXUIElementCreateApplication(gram);
            CFTypeRef value = NULL;
            AXError result = AXUIElementCopyAttributeValue(app, kAXFocusedWindowAttribute, &value);
            if (value) CFRelease(value);
            CFRelease(app);
            return result == kAXErrorSuccess && value ? 0 : 1;
        }
        if (strcmp(argv[1], "editor")) return 2;
        [NSApplication sharedApplication];
        [NSApp setActivationPolicy:NSApplicationActivationPolicyRegular];
        [NSApp finishLaunching];
        window = [[NSWindow alloc] initWithContentRect:NSMakeRect(120, 120, 680, 320)
            styleMask:NSWindowStyleMaskTitled backing:NSBackingStoreBuffered defer:NO];
        window.title = @"Gram test editor";
        editor = [[NSTextView alloc] initWithFrame:window.contentView.bounds];
        editor.richText = NO;
        editor.allowsUndo = NO;
        editor.automaticSpellingCorrectionEnabled = NO;
        editor.automaticQuoteSubstitutionEnabled = NO;
        [window.contentView addSubview:editor];
        [window makeKeyAndOrderFront:nil];
        [window makeFirstResponder:editor];
        [window orderFrontRegardless];
        [NSApp activate];
        // Never accept typed input, paste commands or editor-native Undo.
        [NSEvent addLocalMonitorForEventsMatchingMask:NSEventMaskKeyDown handler:^NSEvent *(NSEvent *event) {
            leakedKey = YES;
            return nil;
        }];
        [NSNotificationCenter.defaultCenter addObserverForName:NSWindowDidResignKeyNotification
            object:window queue:nil usingBlock:^(NSNotification *note) { if (armed) lostFocus = YES; }];
        [NSTimer scheduledTimerWithTimeInterval:0.02 repeats:YES block:^(NSTimer *timer) {
            if (!armed) {
                guardSession();
                guardGram();
                if (!ready) {
                    if (!window.visible || window.windowNumber <= 0) return;
                    window.title = @"Gram test editor: Click this title bar within 60 seconds";
                    ready = YES;
                    sendReply(@{@"pid": @(getpid()), @"window": @(window.windowNumber), @"ready": @YES});
                }
                if (!focused()) return;
                armed = YES;
                window.title = @"Gram test editor: Testing. Do not type or switch apps.";
                guardEditor();
                sendReply(@{@"pid": @(getpid()), @"window": @(window.windowNumber), @"focused": @YES});
            }
            if (lostFocus || !focused()) stop(@"Fixture focus lost.");
            answer();
        }];
        [NSApp run];
    }
    return 0;
}
