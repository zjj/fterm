function expect(condition, message) {
    if (!condition) {
        throw new Error(message);
    }
}

run = function () {
    $.NSApplication.sharedApplication.setActivationPolicy($.NSApplicationActivationPolicyAccessory);
    const dialog = passwordDialog('SSH test prompt');
    const { alert, eye, masked, revealed } = dialog;
    const window = alert.window;
    expect(alert.icon.isEqual($.NSImage.imageNamed($.NSImageNameLockLockedTemplate)),
        'The password prompt must show the system lock instead of the helper icon.');
    expect(masked.isKindOfClass($.NSSecureTextField) && !masked.isHidden && revealed.isHidden,
        'The prompt must start with secure input.');
    window.makeFirstResponder(masked);

    const sample = '  dummy "value" \\ #  ';
    masked.currentEditor.string = sample;
    masked.currentEditor.selectedRange = $.NSMakeRange(4, 3);
    dialog.eye.performClick(eye);
    expect(masked.isHidden && !revealed.isHidden && fieldValue(revealed) === sample,
        'Revealing must show the exact in-progress password.');
    expect(Number(revealed.currentEditor.selectedRange.location) === 4 &&
        Number(revealed.currentEditor.selectedRange.length) === 3,
        'Revealing must preserve focus and selection.');
    expect(ObjC.unwrap(eye.accessibilityLabel) === 'Hide password',
        'The eye must offer to hide a revealed password.');

    const edited = sample + ' more';
    revealed.currentEditor.string = edited;
    dialog.eye.performClick(eye);
    expect(!masked.isHidden && revealed.isHidden && fieldValue(masked) === edited,
        'Hiding must keep edits made while the password was revealed.');
    expect(ObjC.unwrap(revealed.stringValue) === '' &&
        ObjC.unwrap(eye.accessibilityLabel) === 'Show password',
        'Hiding must clear the plain field and reset the eye.');
};
