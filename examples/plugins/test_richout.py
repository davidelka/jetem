"""Tests for richout's column detection. Run from the repo root:

    python3 -m unittest discover -s examples/plugins

The fixtures are real `df -h` / `ps aux` output: their headers separate some
columns with a *single* space, which is what broke the old "split on 2+
spaces" detection.
"""
import os
import sys
import unittest

sys.path.insert(0, os.path.dirname(__file__))
import richout  # noqa: E402

DF = """\
Filesystem      Size  Used Avail Use% Mounted on
tmpfs           1.5G  4.1M  1.5G   1% /run
/dev/nvme0n1p2  937G  813G   77G  92% /
efivarfs        246K  154K   88K  64% /sys/firmware/efi/efivars
none            1.0M     0  1.0M   0% /run/credentials/systemd-journald.service
/dev/nvme0n1p1  1.1G   51M 1022M   5% /boot/efi
"""

PS = """\
USER         PID %CPU %MEM    VSZ   RSS TTY      STAT START   TIME COMMAND
root           1  0.0  0.1  29748 20076 ?        Ss   Nov29   0:22 /sbin/init splash
root           2  0.0  0.0      0     0 ?        S    Nov29   0:00 [kthreadd]
david     429843  1.3  0.0  15064  8600 pts/3    Ss   21:42   0:00 /usr/bin/zsh
"""


# `ps` lets a wide value (a 7-digit VSZ) overflow its column and shift the
# rest of that row right, so no position is blank on *every* line. Built big
# enough (40 rows) that a couple of overflowing rows are a small minority.
PS_OVERFLOW = (
    "USER         PID %CPU %MEM    VSZ   RSS TTY      STAT START   TIME COMMAND\n"
    + "root           2  0.0  0.0      0     0 ?        S    Nov29   0:00 [kthreadd]\n" * 38
    + "root        3033  0.0  0.3 2777320 52432 ?       Ssl  Nov29   0:39 /usr/lib/snapd\n"
    + "root        3305  0.0  0.2 2317972 41888 ?       Ssl  Nov29   1:35 /snap/tailscale\n"
)


FREE = """\
               total        used        free      shared  buff/cache   available
Mem:            14Gi       6.6Gi       1.6Gi       1.1Gi       8.4Gi       8.3Gi
Swap:          4.0Gi       512Mi       3.5Gi
"""

# Every mount path is shorter than "Mounted", so no row crosses the space in
# "Mounted on" — it must still stay one column.
DF_SHORT = """\
Filesystem      Size  Used Avail Use% Mounted on
tmpfs           1.5G  4.1M  1.5G   1% /run
/dev/nvme0n1p2  937G  813G   77G  92% /
"""


class ParseColumns(unittest.TestCase):
    def test_free_has_an_unnamed_first_column(self):
        headers, rows = richout.parse_columns(FREE)
        self.assertEqual(headers, ["", "total", "used", "free", "shared", "buff/cache", "available"])
        self.assertEqual(rows[0][:3], ["Mem:", "14Gi", "6.6Gi"])
        self.assertEqual(rows[1], ["Swap:", "4.0Gi", "512Mi", "3.5Gi", "", "", ""])

    def test_header_with_a_space_stays_one_column_even_when_no_row_crosses_it(self):
        headers, rows = richout.parse_columns(DF_SHORT)
        self.assertEqual(headers[-1], "Mounted on")
        self.assertEqual(len(headers), 6)
        self.assertEqual(rows[0][-1], "/run")


    def test_ps_with_overflowing_rows(self):
        headers, rows = richout.parse_columns(PS_OVERFLOW)
        self.assertEqual(headers, ["USER", "PID", "%CPU", "%MEM", "VSZ", "RSS", "TTY",
                                   "STAT", "START", "TIME", "COMMAND"])
        self.assertEqual(rows[-1], ["root", "3305", "0.0", "0.2", "2317972", "41888", "?",
                                    "Ssl", "Nov29", "1:35", "/snap/tailscale"])


    def test_df_single_space_header(self):
        headers, rows = richout.parse_columns(DF)
        self.assertEqual(headers, ["Filesystem", "Size", "Used", "Avail", "Use%", "Mounted on"])
        self.assertEqual(rows[1], ["/dev/nvme0n1p2", "937G", "813G", "77G", "92%", "/"])
        self.assertEqual(len(rows), 5)

    def test_ps_keeps_command_with_spaces_in_one_cell(self):
        headers, rows = richout.parse_columns(PS)
        self.assertEqual(headers[0], "USER")
        self.assertEqual(headers[-1], "COMMAND")
        self.assertEqual(len(headers), 11)
        self.assertEqual(rows[0][-1], "/sbin/init splash")
        self.assertEqual(rows[2][1], "429843")

    def test_trailing_zsh_partial_line_marker_is_dropped(self):
        # zsh prints a reverse-video `%` + padding when output lacks a final
        # newline; it ends up captured in the command block.
        headers, rows = richout.parse_columns(DF + "%" + " " * 60)
        self.assertEqual(len(rows), 5)

    def test_prose_is_not_a_table(self):
        text = "this is just some\nordinary text that\nwraps over lines here\n"
        self.assertIsNone(richout.parse_columns(text))

    def test_single_line_is_not_a_table(self):
        self.assertIsNone(richout.parse_columns("NAME  AGE\n"))


if __name__ == "__main__":
    unittest.main()
