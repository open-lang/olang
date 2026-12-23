# climate — CO2 emissions and the energy transition

An analysis of global CO2 emissions and energy use. The first stage
downloads Our World in Data's datasets (CSV, about 24 MB in total) and
caches them under `data/`, and every later stage works from that copy.

    olang run main.ol

You can run it again at any time: a partial download is fetched again,
and the outputs in `out/` are rewritten. Git ignores both directories.

## The stages

1. **fetch** — both datasets, with retries, size sanity checks, and
   atomic writes (a partial download can never be mistaken for a
   cached file).
2. **load** — `ods.read_csv_file` on both files; schema and row counts
   reported.
3. **prep** — narrow to the analysis columns, split country rows from
   aggregate rows (World, EU 27, international transport), derive
   per-capita series.
4. **global trajectory** — world CO2 by year, its peak, and a rolling
   decade of growth rates.
5. **top emitters** — total vs per-capita emissions for the latest
   year, and the share of the global total the top ten hold.
6. **decoupling** — countries whose GDP grew over the last measured
   decade while CO2 fell: the absolute-decoupling list.
7. **energy transition** — renewables' share of primary energy, the
   biggest movers since 2000.
8. **relationships** — a cross-sectional join of both datasets on
   country: correlation matrix, a linear model of per-capita CO2
   against per-capita energy use, and a t-test comparing emissions of
   richer and poorer halves.
9. **report** — everything lands in `out/report.md` with SVG charts
   and derived CSVs beside it.

## Data

- [owid/co2-data](https://github.com/owid/co2-data) — CO2 and
  greenhouse-gas emissions, one row per country-year.
- [owid/energy-data](https://github.com/owid/energy-data) — energy
  consumption, mix, and intensity, one row per country-year.

Both are maintained by Our World in Data and published under
Creative Commons BY.
