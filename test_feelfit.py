"""Synthetic import tests. Never use account exports as fixtures."""
import csv
import io
import unittest
from zoneinfo import ZoneInfo

from import_feelfit import FIELDS, parse


class ImportTests(unittest.TestCase):
    def read(self, *rows):
        f = io.StringIO()
        writer = csv.writer(f)
        writer.writerow(["Czas pomiaru", *[n.replace("organizmie", "organiźmie") for n in FIELDS],
                         "Adres MAC urządzenia", "Nazwa urządzenia"])
        for stamp, kg, bmi in rows:
            writer.writerow([stamp, kg, "- -", bmi, *([""] * 10), "private", "private"])
        f.seek(0)
        return parse(f, ZoneInfo("Europe/Warsaw"), 50, 150, True)

    def test_duplicates_and_family_rows(self):
        item = ("01/06/2025 09:00:00", 72, 23)
        result = self.read(item, item, (item[0], 26, 18), (item[0], 70, "- -"))
        self.assertEqual(result, [{"measured_at": "2025-06-01T09:00:00+02:00",
                                   "metrics": {"weight_kg": 72, "bmi": 23}}])

    def test_conflicts(self):
        stamp = "01/06/2025 09:00:00"
        with self.assertRaises(ValueError):
            self.read((stamp, 72, 23), (stamp, 73, 23))

    def test_dst(self):
        for stamp in ("30/03/2025 02:15:00", "26/10/2025 02:15:00"):
            with self.assertRaises(ValueError):
                self.read((stamp, 72, 23))


if __name__ == "__main__":
    unittest.main()
