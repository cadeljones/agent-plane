BEGIN {
    FS = "\t"
    CARD["||"] = "1"
    CARD["|o"] = "0..1"
    CARD["o|"] = "0..1"
    CARD["}o"] = "N"
    CARD["o{"] = "N"
    CARD["}|"] = "1..N"
    CARD["|{"] = "1..N"
}

function fail(message) {
    printf "%s:%d: %s\n", FILENAME, FNR, message > "/dev/stderr"
    failed = 1
    exit 1
}

function human(entity,    text) {
    text = tolower(entity)
    gsub(/_/, " ", text)
    return text
}

function collapsed(layer) {
    return toupper(layer) "_LAYER"
}

function without_slot(label,    i) {
    i = index(label, "{} ")
    return i ? substr(label, 1, i - 1) substr(label, i + 3) : label
}

function fill_slot(label, text,    i) {
    i = index(label, "{}")
    return i ? substr(label, 1, i - 1) text substr(label, i + 2) : label " " text
}

function cardinality(card) {
    return CARD[substr(card, 1, 2)] ":" CARD[substr(card, 5, 2)]
}

function members(layer,    i, list) {
    list = ""
    for (i = 1; i <= entity_count; i++)
        if (entity_layer[entities[i]] == layer) list = list (list == "" ? "" : ",") entities[i]
    return list
}

function system_diagram(    out, i, k, all) {
    out = "flowchart LR\n"
    for (i = 1; i <= layer_count; i++) {
        k = layers[i]
        out = out "    subgraph " k "[" layer_name[k] "]\n"
        all = members(k)
        gsub(/,/, "\n        ", all)
        out = out "        " all "\n    end\n"
    }
    out = out "\n"
    for (i = 1; i <= rel_count; i++)
        out = out "    " rel_from[i] " -- \"" cardinality(rel_card[i]) " " without_slot(rel_label[i]) "\" --- " rel_to[i] "\n"
    out = out "\n"
    for (i = 1; i <= layer_count; i++)
        out = out "    style " layers[i] " fill:" layer_color[layers[i]] ",stroke:#888\n"
    all = ""
    for (i = 1; i <= entity_count; i++) all = all (all == "" ? "" : ",") entities[i]
    return out "    classDef entity fill:#fff,stroke:#666\n    class " all " entity\n"
}

function layer_diagram(layer,    out, edges, i, a, b, la, lb, other, others, other_count, seen) {
    edges = ""
    other_count = 0
    for (i = 1; i <= rel_count; i++) {
        a = rel_from[i]
        b = rel_to[i]
        la = entity_layer[a]
        lb = entity_layer[b]
        if (la != layer && lb != layer) continue
        other = ""
        if (la == lb) {
            edges = edges "    " a " " rel_card[i] " " b " : \"" without_slot(rel_label[i]) "\"\n"
        } else if (la == layer) {
            edges = edges "    " a " " rel_card[i] " " collapsed(lb) " : \"" fill_slot(rel_label[i], human(b)) "\"\n"
            other = lb
        } else {
            edges = edges "    " collapsed(la) " " rel_card[i] " " b " : \"" human(a) " " without_slot(rel_label[i]) "\"\n"
            other = la
        }
        if (other != "" && !(other in seen)) {
            seen[other] = 1
            others[++other_count] = other
        }
    }
    out = "erDiagram\n    direction LR\n"
    for (i = 1; i <= other_count; i++)
        out = out "    " collapsed(others[i]) "[\"" layer_name[others[i]] "\"]\n"
    out = out edges
    for (i = 1; i <= entity_count; i++)
        if (entity_layer[entities[i]] == layer && entity_attrs[entities[i]] != "")
            out = out "    " entities[i] " { " entity_attrs[entities[i]] " }\n"
    out = out "    classDef own fill:" layer_color[layer] "\n    class " members(layer) " own\n"
    for (i = 1; i <= other_count; i++) {
        out = out "    classDef " others[i] "Layer fill:" layer_color[others[i]] ",stroke:#333,stroke-width:3px\n"
        out = out "    class " collapsed(others[i]) " " others[i] "Layer\n"
    }
    return out
}

FNR == NR {
    if ($1 == "layer") {
        layers[++layer_count] = $2
        layer_name[$2] = $3
        layer_color[$2] = $4
    } else if ($1 == "entity") {
        if (!($3 in layer_name)) fail("unknown layer " $3)
        entities[++entity_count] = $2
        entity_layer[$2] = $3
        entity_attrs[$2] = $4
    } else if ($1 == "relationship") {
        if (!($2 in entity_layer)) fail("unknown entity " $2)
        if (!($4 in entity_layer)) fail("unknown entity " $4)
        if (!(substr($3, 1, 2) in CARD) || !(substr($3, 5, 2) in CARD)) fail("unknown cardinality " $3)
        rel_count++
        rel_from[rel_count] = $2
        rel_card[rel_count] = $3
        rel_to[rel_count] = $4
        rel_label[rel_count] = $5
    } else if ($0 != "") {
        fail("unknown record type " $1)
    }
    next
}

/^<!-- diagram: [a-z]+ -->$/ {
    if (inside) fail("nested diagram marker")
    name = $0
    sub(/^<!-- diagram: /, "", name)
    sub(/ -->$/, "", name)
    if (name != "system" && !(name in layer_name)) fail("unknown diagram " name)
    print
    print "```mermaid"
    printf "%s", (name == "system" ? system_diagram() : layer_diagram(name))
    print "```"
    inside = 1
    next
}

/^<!-- \/diagram -->$/ {
    if (!inside) fail("diagram end marker without start")
    inside = 0
}

!inside { print }

END {
    if (!failed && inside) fail("unterminated diagram marker")
    exit failed
}
