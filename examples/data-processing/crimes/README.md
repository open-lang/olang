# crimes — 8.6 million rows, end to end

The complete City of Chicago crime record from 2001 to the present, 8.6
million rows in about 2 GB of CSV. The program downloads it, analyses it
and models it. The machine learning is written in olang.

    olang run main.ol

The first run downloads about 2 GB and caches it under `data/`. A cached
run takes a few minutes, most of it spent training the model. Git
ignores `data/` and `out/`.

## The stages

1. **fetch** — the full extract, with retries, a 1.5 GB sanity floor,
   and atomic writes.
2. **load** — 8.6M x 22 through the general (quoted-CSV) parser,
   profiled for null coverage.
3. **derive** — month and hour parsed out of 8.6 million timestamp
   strings by one bulk lambda each.
4. **trend** — incidents per year with a fitted linear decline
   (R² ≈ 0.9 over two decades).
5. **categories** — the 34 primary types, ranked, with per-type arrest
   rates.
6. **rhythm** — incidents by hour and by month. The report points out
   the spike at midnight, which comes from how the data is entered.
7. **chi-square** — arrest x domestic-flag independence, rejected at
   χ² ≈ 33,000.
8. **k-means** (in olang) — Lloyd's algorithm over ~900k recent
   geocoded incidents, k=10.
9. **logistic regression** (in olang) — arrest prediction from time,
   place, and category features on incidents since 2025: ~305k training
   rows x 11 features x 100 epochs of full-batch gradient descent,
   with held-out accuracy, precision/recall, AUC, and the loss curve
   to show that it converged.
10. **report** — `out/report.md`, five SVG charts, three derived CSVs.

The run prints the time each stage took. Between them the stages cover
the CSV reader on a 2 GB file, lambdas over 8.6 million cells, group-bys
and joins, and training loops written as ordinary olang functions.

## Data

[City of Chicago — Crimes 2001 to Present](https://data.cityofchicago.org/Public-Safety/Crimes-2001-to-Present/ijzp-q8t2),
public domain. Incidents with unknown time are stamped midnight in the
source; the report calls this out where it shows.
