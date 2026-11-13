function error(message) {
    printf "%s:%d: %s\n", FILENAME, FNR, message
    failed = 1
}
FNR == 1 {
    previous = 0
    if ($0 !~ /^# [^ ]/) error("file must start with an H1 title")
}
/^#+ / {
    match($0, /^#+/)
    level = RLENGTH
    if (level == 1 && FNR != 1) error("only one H1 title is allowed")
    if (level > previous + 1) error("heading levels must not be skipped")
    if (level > 5) error("headings must leave room for build demotion")
    if (FILENAME == "GLOSSARY.md" && FNR != 1) error("glossary terms must use bold labels, not headings")
    previous = level
}
END {
    exit failed
}
