// The map-of-records benchmark: sales summed per region in a hash map
// of structs, walked in first-insertion order as olang's maps are.
#include <chrono>
#include <cstdint>
#include <cstdio>
#include <string>
#include <unordered_map>
#include <vector>

struct S {
    int64_t count, total, top;
};

int main() {
    const int64_t n = 2000000;
    auto t0 = std::chrono::steady_clock::now();
    std::unordered_map<std::string, size_t> index;
    std::vector<std::pair<std::string, S>> rows;
    int64_t seed = 42;
    for (int64_t i = 0; i < n; i++) {
        seed = seed * 48271 % 2147483647;
        std::string region = "r" + std::to_string(seed % 300);
        seed = seed * 48271 % 2147483647;
        int64_t amount = seed % 10000;
        auto it = index.find(region);
        if (it == index.end()) {
            index.emplace(region, rows.size());
            rows.push_back({region, {1, amount, amount}});
        } else {
            S &s = rows[it->second].second;
            s.count += 1;
            s.total += amount;
            if (amount > s.top) s.top = amount;
        }
    }
    int64_t check = 0;
    for (auto &r : rows) check = (check * 31 + r.second.count * 7 + r.second.total + r.second.top) % 1000000007;
    auto ms = std::chrono::duration_cast<std::chrono::milliseconds>(std::chrono::steady_clock::now() - t0).count();
    printf("CHECK %lld\nMS %lld\n", (long long)((int64_t)rows.size() * 1000000000000LL + check), (long long)ms);
}
