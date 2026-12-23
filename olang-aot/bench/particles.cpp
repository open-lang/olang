// The record-heavy benchmark: particles as plain structs updated in a
// vector, the same arithmetic in the same order as particles.ol.
#include <chrono>
#include <cmath>
#include <cstdint>
#include <cstdio>
#include <vector>

struct P {
    double x, y, vx, vy;
    int64_t hits;
};

int main() {
    const int n = 4000, steps = 4000;
    const double dt = 0.01;
    std::vector<P> ps;
    int64_t seed = 42;
    for (int i = 0; i < n; i++) {
        seed = seed * 48271 % 2147483647;
        double x = 100.0 * (double)seed / 2147483647.0;
        seed = seed * 48271 % 2147483647;
        double y = 100.0 * (double)seed / 2147483647.0;
        seed = seed * 48271 % 2147483647;
        double vx = 20.0 * (double)seed / 2147483647.0 - 10.0;
        seed = seed * 48271 % 2147483647;
        double vy = 20.0 * (double)seed / 2147483647.0 - 10.0;
        ps.push_back({x, y, vx, vy, 0});
    }
    auto t0 = std::chrono::steady_clock::now();
    for (int s = 0; s < steps; s++) {
        for (auto &p : ps) {
            double dx = p.vx * dt, dy = p.vy * dt;
            double x = p.x + dx, y = p.y + dy;
            P q = p;
            q.x = x;
            q.y = y;
            if (x < 0.0 || x > 100.0) { q.vx = 0.0 - p.vx; q.hits++; }
            if (y < 0.0 || y > 100.0) { q.vy = 0.0 - p.vy; q.hits++; }
            p = q;
        }
    }
    int64_t hits = 0;
    double sum = 0.0;
    for (auto &p : ps) {
        hits += p.hits;
        sum = sum + p.x + p.y;
    }
    auto ms = std::chrono::duration_cast<std::chrono::milliseconds>(std::chrono::steady_clock::now() - t0).count();
    printf("CHECK %lld\nMS %lld\n", (long long)(hits * 1000000 + (int64_t)std::round(sum)), (long long)ms);
}
