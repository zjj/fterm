#!/usr/bin/osascript -lJavaScript
ObjC.import('AppKit');

const title = 'fterm — SSH';
const maskedTag = 1;
const revealedTag = 2;

function updateEye(button, showing) {
    const label = showing ? 'Hide password' : 'Show password';
    const symbol = showing ? 'eye.slash' : 'eye';
    if ($.NSImage.respondsToSelector('imageWithSystemSymbolName:accessibilityDescription:')) {
        button.image = $.NSImage.imageWithSystemSymbolNameAccessibilityDescription(symbol, label);
    } else {
        button.title = showing ? 'Hide' : 'Show';
    }
    button.toolTip = label;
    button.setAccessibilityLabel(label);
}

function fieldValue(field, editor = field.currentEditor) {
    return ObjC.unwrap(editor.isNil() ? field.stringValue : editor.string);
}

ObjC.registerSubclass({
    name: 'FtermAskpassVisibility',
    superclass: 'NSObject',
    methods: {
        'toggle:': {
            types: ['void', ['id']],
            implementation: function (button) {
                const row = button.superview;
                const masked = row.viewWithTag(maskedTag);
                const revealed = row.viewWithTag(revealedTag);
                const showing = revealed.isHidden;
                const from = showing ? masked : revealed;
                const to = showing ? revealed : masked;
                const editor = from.currentEditor;
                const value = fieldValue(from, editor);
                const selection = editor.isNil() ? $.NSMakeRange(value.length, 0) : editor.selectedRange;

                const window = button.window;
                window.endEditingFor(from);
                from.hidden = true;
                from.stringValue = '';
                to.stringValue = value;
                to.hidden = false;
                window.makeFirstResponder(to);

                const nextEditor = to.currentEditor;
                if (!nextEditor.isNil()) {
                    if (showing) {
                        // Keep the revealed credential literal, without text substitutions or spelling checks.
                        nextEditor.automaticQuoteSubstitutionEnabled = false;
                        nextEditor.automaticDashSubstitutionEnabled = false;
                        nextEditor.automaticTextReplacementEnabled = false;
                        nextEditor.automaticSpellingCorrectionEnabled = false;
                        nextEditor.continuousSpellCheckingEnabled = false;
                    }
                    nextEditor.selectedRange = selection;
                }
                updateEye(button, showing);
            }
        }
    }
});

function passwordDialog(prompt) {
    const alert = $.NSAlert.alloc.init;
    alert.icon = $.NSImage.imageNamed($.NSImageNameLockLockedTemplate);
    alert.messageText = title;
    alert.informativeText = prompt;
    alert.addButtonWithTitle('OK');
    alert.addButtonWithTitle('Cancel');

    const row = $.NSView.alloc.initWithFrame($.NSMakeRect(0, 0, 320, 28));
    const fieldFrame = $.NSMakeRect(0, 2, 272, 24);
    const masked = $.NSSecureTextField.alloc.initWithFrame(fieldFrame);
    const revealed = $.NSTextField.alloc.initWithFrame(fieldFrame);
    masked.tag = maskedTag;
    revealed.tag = revealedTag;
    revealed.hidden = true;
    masked.setAccessibilityLabel('Password');
    revealed.setAccessibilityLabel('Password');
    row.addSubview(masked);
    row.addSubview(revealed);

    const controller = $.FtermAskpassVisibility.alloc.init;
    const eye = $.NSButton.alloc.initWithFrame($.NSMakeRect(278, 0, 42, 28));
    eye.target = controller;
    eye.action = 'toggle:';
    updateEye(eye, false);
    row.addSubview(eye);

    alert.accessoryView = row;
    alert.layout;
    alert.window.initialFirstResponder = masked;
    return { alert, masked, revealed, eye, controller };
}

function run(argv) {
    if (argv.length !== 1) {
        throw new Error('Expected one OpenSSH prompt.');
    }
    const prompt = argv[0];
    const kind = ObjC.unwrap($.NSProcessInfo.processInfo.environment.objectForKey('SSH_ASKPASS_PROMPT'));
    if (kind === 'confirm' || prompt.includes('(yes/no')) {
        const app = Application.currentApplication();
        app.includeStandardAdditions = true;
        app.displayDialog(prompt, {
            withTitle: title,
            buttons: ['Cancel', 'Yes'],
            defaultButton: 'Cancel',
            cancelButton: 'Cancel'
        });
        return 'yes';
    }

    const app = $.NSApplication.sharedApplication;
    app.setActivationPolicy($.NSApplicationActivationPolicyAccessory);
    const dialog = passwordDialog(prompt);
    app.activateIgnoringOtherApps(true);
    if (Number(dialog.alert.runModal) !== Number($.NSAlertFirstButtonReturn)) {
        throw new Error('SSH authentication canceled.');
    }
    return fieldValue(dialog.revealed.isHidden ? dialog.masked : dialog.revealed);
}
