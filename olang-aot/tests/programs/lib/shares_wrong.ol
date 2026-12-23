println("lib/shares_wrong.ol runs")
use shares { area, hidden }
share fn unreached() = area(1, 2)
