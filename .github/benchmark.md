## Benchmark

Time until the full answer, on a real workbook with 55 sheets. MacBook with an M1 chip, Gemma 4 E4B, Thinking off, each question asked once per version.

| Question | v0.1.9 | This version |
| --- | ---: | ---: |
| Activated vehicles by dealer | 31 s | 7 s |
| Branch with the highest accessory revenue | 32 s | 13 s |
| Vehicles in stock for over 60 days, by branch | 66 s | 13 s |
| List of vehicles sold in December 2025 | 51 s | 11 s |
| Vehicles received, by model group | 72 s | 35 s |
| Vehicles received, by branch | 60 s | 49 s |
| Best-stocked model | 49 s | 24 s |
| Vehicles assembled, by branch | 40 s | 18 s |
| Customers by province | 42 s | 16 s |
| Accessory revenue by salesperson | 60 s | 17 s |
| **Total** | **504 s** | **201 s** |

This version also reads the file once when you add it (16 s here), while you type. That time is not included in the table. Small workbooks were already fast and gain less. Times on Windows depend on your hardware and were not measured.
