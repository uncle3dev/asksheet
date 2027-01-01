## Benchmark

The same 20 questions on a made-up workbook with 49 sheets (about 3,300 rows of data), Thinking off, each asked once. The score compares the calculated table with a hand-written query. Comments are not scored.

| | Gemma 4 E4B on this computer | DeepSeek V4.1 Flash (1214) through its API |
| --- | ---: | ---: |
| Correct tables | 20 of 20 | 20 of 20 |
| Time for all 20 | 342 s | 40 s |
| Average per question | 17 s | 2 s |
| Text sent per question | nothing leaves the computer | about 4,000 tokens |
| Cost per question | free | under $0.002 |

Gemma ran on a MacBook Air with an M1 chip. An earlier run scored 16 for Gemma. Two of those four misses were real and led to new checks in this version; the other two were correct answers that the scoring was too strict to accept, so the scoring was changed. Because the checks were tuned on these questions, expect lower scores on your own files. With Thinking on, DeepSeek also scored 20 and took 87 s.
