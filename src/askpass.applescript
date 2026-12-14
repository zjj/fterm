#!/usr/bin/osascript
on run argv
    set promptText to item 1 of argv
    if promptText contains "(yes/no" or (system attribute "SSH_ASKPASS_PROMPT") is "confirm" then
        display dialog promptText with title "fterm — SSH" buttons {"Cancel", "Yes"} default button "Cancel" cancel button "Cancel"
        return "yes"
    end if
    set response to display dialog promptText with title "fterm — SSH" default answer "" with hidden answer
    return text returned of response
end run
