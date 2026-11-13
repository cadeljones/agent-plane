FNR == 1 && NR > 1 { print "" }
FILENAME != "spec/README.md" && /^#+ / { $0 = "#" $0 }
{ print }
