"""Preview or atomically import one Polish metric FeelFit export over local MCP."""
import argparse
import csv
import io
import math
import sys
from datetime import datetime, timezone
from pathlib import Path
from zoneinfo import ZoneInfo, ZoneInfoNotFoundError

from check_mcp import LocalClient

FIELDS = {
    "Waga(kg)": "weight_kg",
    "Tłuszcz ciała(%)": "body_fat_pct",
    "BMI": "bmi",
    "Mięśnie szkieletowe(%)": "skeletal_muscle_pct",
    "Masa mięśniowa(kg)": "muscle_kg",
    "Białko(%)": "protein_pct",
    "BMR (podstawowa przemiana materii)(kcal)": "bmr_kcal",
    "Masa ciała bez tłuszczu(kg)": "fat_free_kg",
    "Tłuszcz podskórny(%)": "subcutaneous_fat_pct",
    "Poziom trzewnej tkanki tłuszczowej": "visceral_fat_level",
    "Zawartość wody w organizmie(%)": "water_pct",
    "Masa kości(kg)": "bone_kg",
    "WIEK METABOLICZNY": "metabolic_age",
}


def parse(stream, tz, low, high, require_bmi):
    reader = csv.DictReader(stream)
    # Some Polish exports spell this header with ź.
    names = [h.replace("organiźmie", "organizmie") for h in reader.fieldnames or []]
    reader.fieldnames = names
    if len(set(names)) != len(names) or not {"Czas pomiaru", *FIELDS}.issubset(names):
        raise ValueError("Expected Polish FeelFit CSV with metric units and all 13 headers")
    selected = {}
    skipped = duplicates = 0
    for row in reader:
        try:
            if None in row or None in row.values():
                raise ValueError()
            local = datetime.strptime(row["Czas pomiaru"].strip(), "%d/%m/%Y %H:%M:%S")
            ts = local.replace(tzinfo=tz)
            if ts.utcoffset() != ts.replace(fold=1).utcoffset():
                raise ValueError("Ambiguous or nonexistent local time")
            metrics = {key: float(row[col].strip().replace(",", "."))
                       for col, key in FIELDS.items() if row[col].strip() not in ("", "- -", "--", "-")}
            if not all(map(math.isfinite, metrics.values())) or metrics["weight_kg"] <= 0:
                raise ValueError()
        except (ValueError, KeyError) as exc:
            raise ValueError(f"Invalid fields or ambiguous local time at line {reader.line_num}") from exc
        if not low <= metrics["weight_kg"] <= high or (require_bmi and "bmi" not in metrics):
            skipped += 1
            continue
        instant = ts.astimezone(timezone.utc)
        if instant in selected:
            if selected[instant]["metrics"] != metrics:
                raise ValueError(f"Conflicting duplicate at line {reader.line_num}")
            duplicates += 1
        selected[instant] = dict(measured_at=ts.isoformat(), metrics=metrics)
    readings = [selected[t] for t in sorted(selected)]
    print(f"Selected {len(readings)}, excluded {skipped}, repeated rows {duplicates}")
    if not 1 <= len(readings) <= 1000:
        raise ValueError("Select 1–1000 unique measurements per file")
    dates = {x["measured_at"][:10] for x in readings}
    full = sum(len(x["metrics"]) == len(FIELDS) for x in readings)
    print(f"{min(dates)} to {max(dates)}, {len(dates)} local days, {full} complete readings")
    return readings


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("file", nargs="?", default="-", help="CSV file or - for stdin")
    parser.add_argument("--timezone", default="Europe/Warsaw")
    parser.add_argument("--min-kg", type=float, required=True)
    parser.add_argument("--max-kg", type=float, required=True)
    parser.add_argument("--require-bmi", action="store_true", help="Exclude rows without BMI")
    parser.add_argument("--expect", type=int, help="Expected unique reading count, required for --apply")
    parser.add_argument("--apply", action="store_true")
    parser.add_argument("--token-file", type=Path, default=Path("/srv/teamstic/config/mcp_auth_token"))
    args = parser.parse_args()
    if not 0 < args.min_kg <= args.max_kg <= 1000:
        parser.error("Invalid weight range")
    tz = ZoneInfo(args.timezone)
    with (io.TextIOWrapper(sys.stdin.buffer, encoding="utf-8-sig", newline="") if args.file == "-"
          else open(args.file, encoding="utf-8-sig", newline="")) as stream:
        readings = parse(stream, tz, args.min_kg, args.max_kg, args.require_bmi)
    if args.expect is not None and len(readings) != args.expect:
        raise ValueError("Unexpected count. No writes attempted")
    if not args.apply:
        print("Preview only. Check profile and filters before applying.")
        return
    if args.expect is None:
        parser.error("--apply requires --expect from the preview")
    client = LocalClient(args.token_file.read_text().strip())
    client.check(journal=True)
    result = client.call("log_body_measurements", source="feelfit_csv", measurements=readings)
    print(f"Inserted {result['inserted']}, duplicates {result['duplicates']}")
    expected = {datetime.fromisoformat(x["measured_at"]): x["metrics"] for x in readings}
    offset = 0
    while expected and offset is not None:
        page = client.call("get_body_measurements", timezone=args.timezone, limit=100,
                           offset=offset, start=readings[0]["measured_at"][:10],
                           end=readings[-1]["measured_at"][:10])
        for item in page["items"]:
            instant = datetime.fromisoformat(item["measured_at"])
            if expected.get(instant) == item["metrics"]:
                del expected[instant]
        offset = page["next_offset"]
    if expected:
        raise RuntimeError("Read-back verification failed. Check stored measurements")
    print(f"Verified {len(readings)} measurements")


if __name__ == "__main__":
    try:
        main()
    except (ValueError, RuntimeError, OSError, ZoneInfoNotFoundError, csv.Error) as err:
        sys.exit(str(err))
