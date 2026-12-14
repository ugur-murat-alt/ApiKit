# Q1 v2 active allocation ve schema mekanizması

Kampanya `2026-12-13T22:08:18Z` tarihinde tamamlandı. Denetim 96 çiftin 192 DHAT profilini, ham hash/toplamları ve bütün marginal stack toplamlarını doğruladı. Her process 100 warmup ardından 500 veya 1000 tam yanıt alır; 12 parity kaydı korunur.

Ham rapor: `/workspace/scratch/a20add72f04a/ApiKit/target/q1-campaign/allocations-active/allocations.json`; SHA-256 `aec660c26390a2f4c2531c8e24a8e320d348006b7cfbb8d357c44c1878c5f9f0`. JSON receipt bütün point/stack kaynak yollarını, pointer ve hashleri içerir.

## Altı denemenin medyanları

| Yol | Varyant | Allocation/request | Allocated B/request |
|---|---|---:|---:|
| /auth | raw | 53.003000 | 13271.686000 |
| /auth | base | 47.000000 | 18293.000000 |
| /auth | entry | 45.000000 | 17125.000000 |
| /auth | head | 45.000000 | 17125.000000 |
| /cache | raw | 46.081000 | 14056.387000 |
| /cache | base | 39.080000 | 18938.760000 |
| /cache | entry | 37.081000 | 17770.936000 |
| /cache | head | 37.081000 | 17770.784000 |
| /sql | raw | 61.312000 | 22588.519000 |
| /sql | base | 54.562000 | 30476.048000 |
| /sql | entry | 52.802000 | 29333.856000 |
| /sql | head | 52.731000 | 29331.584000 |
| /schema | raw | 95.026000 | 18226.727000 |
| /schema | base | 70.028000 | 20818.208000 |
| /schema | entry | 70.038000 | 20889.144000 |
| /schema | head | 70.040000 | 20865.672000 |

## Eşleştirilmiş etkiler

Yüzdeler altı eşleşmenin değişim medyanıdır; ayrı varyant medyanlarının oranı değildir. Köşeli parantezler mevcut raporun %95 güven aralığıdır.

| Yol | Referans → aday | Count değişimi % [%95 GA] | Byte değişimi % [%95 GA] |
|---|---|---:|---:|
| /auth | raw → head | -15.094340 [-15.105552, -15.080847] | +29.046396 [+29.025142, +29.132634] |
| /auth | base → head | -4.254957 [-4.255319, -4.238659] | -6.382696 [-6.384956, -6.316347] |
| /auth | entry → head | +0.000000 [-0.011109, +0.026670] | +0.001869 [-0.036599, +0.115448] |
| /cache | raw → head | -19.531250 [-19.532572, -19.530402] | +26.423078 [+26.421334, +26.460153] |
| /cache | base → head | -5.117576 [-5.120135, -5.110161] | -6.168936 [-6.187647, -6.133405] |
| /cache | entry → head | -0.002697 [-0.008090, +0.008091] | +0.000135 [-0.014448, +0.035795] |
| /sql | raw → head | -13.868504 [-14.664986, -12.854493] | +29.870367 [+29.640667, +30.160699] |
| /sql | base → head | -3.234489 [-4.267297, -2.048082] | -3.741482 [-3.899502, -3.579605] |
| /sql | entry → head | +0.035017 [-0.598998, +0.371316] | -0.009462 [-0.076660, +0.096781] |
| /schema | raw → head | -26.296189 [-26.365415, -26.213006] | +14.480112 [+12.997608, +16.247985] |
| /schema | base → head | +0.044244 [-0.065694, +0.144274] | +0.539375 [-0.957974, +1.968035] |
| /schema | entry → head | +0.032813 [-0.119865, +0.109956] | +0.296159 [-1.784674, +1.443091] |

## Doğrudan allocation-site kanıtı

- `/auth`, `/cache`, `/sql`: base her request için 728 B request future + 440 B response future ayırır. Entry ve head’in her biri için ilgili 36 process profilinde bu iki allocation-site tamamen yoktur. Yapısal fark 2 allocation ve 1168 B/request; toplam slope diğer işlerin allocation değişimlerini de içerir.
- `/schema`: base/entry/head bütün altı çiftte 1×728 B request + 1×440 B response future/request korur. Bu yolda gerekli validasyonlar çalışır.
- `manage` future: bütün managed senaryolarda her çiftte 1×4424 B/request. Caller context bölünmeleri ve negatif tek-stack farkları birlikte toplanmıştır. Daha büyük outer future iddiası yoktur.
- Seçim yalnız `new<…future>` allocation-site frame’iyle yapılmıştır; bağlamda manage/request/response geçmesi tek başına attribution değildir.
- Ham N/2N future sayıları 600/1100 olarak da denetlenmiştir. Yokluk bulgusu yalnız slope=0 değil, ilgili ham allocation noktalarının yokluğudur.

## Yorum sınırları

- Base→head no-op kazanımlarının schema mekanizması entry’de zaten mevcuttur. Entry→head dört senaryonun count/byte güven aralıkları sıfırı içerir; yeni app.rs başlangıç değişikliklerine aktif request kazanımı yüklenmez.
- Typed `/schema` için base→head count/byte değişimi belirsizdir; kazanç veya kesin regresyon iddiası yoktur.
- Final APIKit native Axum’a göre dört aktif senaryoda daha az allocation bloğu, fakat daha fazla allocated B/request kullanır. Allocation-count ana/ileri verdictlerinin met olması byte/RSS/CPU kabulü değildir.
- N/2N process sırası trial 0..5 için AB, BA, BA, AB, AB, BA şeklindedir; mevcut balanced_order algoritması korunur.
- Instrumented süre CPU/latency kanıtı değildir. Marginal allocation traffic, peak RSS veya canlı nesne boyutu değildir.
- Ham dosyalar, ürün kaynağı ve ölçüm kapıları değiştirilmemiştir.
