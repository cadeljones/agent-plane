/^\*\*[^*]+\*\*$/ {
    term = substr($0, 3, length($0) - 4)
    key = tolower(term)
    if (count && key < previous_key) {
        printf "%s:%d: \"%s\" must come before \"%s\"\n", FILENAME, FNR, term, previous
        failed = 1
    }
    previous = term
    previous_key = key
    count++
}
/^\*\*/ && $0 !~ /^\*\*[^*]+\*\*$/ {
    printf "%s:%d: glossary terms must use standalone **Term** labels\n", FILENAME, FNR
    failed = 1
}
END {
    if (!count) {
        printf "%s: glossary must contain bold term labels\n", FILENAME
        failed = 1
    }
    exit failed
}
