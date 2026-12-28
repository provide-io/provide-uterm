# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later

# Go prints a rounded percentage. Compare statement counts before rounding.
NR == 1 {
    if ($0 != "mode: atomic" || minimum !~ /^[0-9]+([.][0-9]+)?$/ || minimum > 100) {
        invalid = 1
    }
    next
}
NF != 3 || $1 !~ /:[0-9]+[.][0-9]+,[0-9]+[.][0-9]+$/ || $2 !~ /^[0-9]+$/ || $3 !~ /^[0-9]+$/ {
    invalid = 1
    next
}
{
    total += $2
    if ($3 > 0) {
        covered += $2
    } else if ($2 > 0 && missed++ < 20) {
        print "uncovered:", $1, "(" $2 " statements)"
    }
}
END {
    if (invalid || !total) {
        print "invalid coverage profile, threshold or empty statement set"
        exit 1
    }
    printf "coverage: %d/%d statements (%.6f%%, required %s%%)\n", covered, total, covered * 100 / total, minimum
    exit (covered * 100 < total * minimum)
}
