# Q1: kullanılmayan başlangıç işinin kaynak düzeyindeki etkisi

Bu not mevcut, korunmuş DHAT ve ELF kayıtlarının analizidir. Yeni sunucu,
profiler, derleme veya ölçüm çalıştırılmadı. Tek süreçlik enstrümantasyon
pilotları request başına allocation, CPU, RSS, başlangıç süresi veya ürün
hedefinin karşılanması için tekrarlı kabul kanıtı değildir.

## Doğrulanan başlangıç allocation'ları

Fixture, metrics ve aktif entegrasyonlar kapalıyken 100 ısınma ve 500 tamamlanmış
`/json` yanıtı üretiyor. Aşağıdaki bloklar `Api::build` / `AppTasks::new` çağrı
zincirlerinden geliyor; request maliyetine bölünmüyor.

| Kaynak | Önce | Sonra | Ham DHAT kimliği |
|---|---:|---:|---|
| Metrics konfigüre edilmemişken method/path ve HEAD label biçimlendirmesi | 16 blok, toplam 200 B | İlgili allocation point'i yok | `entry-all-matched`: `/pps/83` ve `/pps/84`; `final-all` tam point taraması |
| Jobs/outbox derlenmiş fakat kullanılmıyorken ayrı admission cancellation token'ı | 1 blok, 112 B | İlgili allocation point'i ve getter çağrı stack'i yok | `entry-all-matched`: `/pps/88`; `final-all` tam point taraması |
| Supervisor'ın kendi cancellation token'ı | 1 blok, 112 B | 1 blok, 112 B | `entry-all-matched`: `/pps/87`; `final-all`: `/pps/91` |
| All-feature `AppTaskState` allocation'ı | 1 blok, 296 B | 1 blok, 296 B | `entry-all-matched`: `/pps/89`; `final-all`: `/pps/92` |

Label allocation'larının kaynak frame'leri eski `app.rs:2106` ve
`app.rs:2108` konumlarını gösteriyor. Yeni kod bunları mevcut metrics
konfigürasyonu koşulunun içinde oluşturuyor. Bu fixture'daki 200 B/16 blok,
her uygulamaya genellenen sabit bir kazanç değildir; route sayısı ve adlarıyla
ilişkilidir.

Admission token'ının eski frame'i `AppTasks::new (app.rs:145)`; ayrı
`TaskSupervisor::with_policy (tasks.rs:137)` token'ı her iki kayıtta da
korunuyor. Token artık aynı mutex altında ilk tüketicide oluşturuluyor;
kapanıştan veya supervisor sahipliği aktarımından sonraki ilk erişim iptal
edilmiş token veriyor. Çalışan consumer için cancellation ve sahiplik işi
kaldırılmıyor.

Eski `entry-default` pilotunda aynı label kaynakları `/pps/87` ve `/pps/88`
ile 200 B/16 blok gösteriyor; `final-default` kaydında bu label point'leri yok.
Default feature set'inde ayrı jobs/outbox admission token'ı zaten bulunmadığı
için defaulta 112 B kazanç yazılmıyor. Eski default pilotu açıkça
`--num-callers=24` seçiyor, yeni profiller bu bayrağı taşımıyor. Aynı
enstrümantasyon konfigürasyonuyla mekanizma karşılaştırması için
`entry-all-matched` / `final-all` çifti esas alınıyor.

## CORS bağlantı erişimi ve statik binary sonucu

`InstalledCors` callback'i yalnız `.cors()` kaydında oluşturuluyor.
`CorsPolicy::check`, kaynak I/O öncesindeki `CorsPolicy::layer` hazırlığı ve
`with_state` sonrasındaki dış CORS katman sırası korunuyor. Korunmuş `nm`
çıktılarında native service ve response future adlarını taşıyan tanımlı
semboller aşağıdaki gibi değişiyor:

| Binary | `tower_http::cors::Cors<...>` | `tower_http::cors::ResponseFuture<...>` |
|---|---:|---:|
| entry-default | 5 | 4 |
| final-default | 0 | 0 |
| entry-all | 5 | 5 |
| final-all | 0 | 0 |
| final-active | 0 | 0 |

Bu, korunmuş binary'lerdeki bağlantı erişimi bulgusudur. CORS policy kontrolü,
layer hazırlığı ve drop glue sembollerinin bir kısmı hâlâ bağlıdır; tüm CORS
kodunun sıfırlandığı iddia edilmiyor. Active binary için bu analizde yalnız
final durum kaydı bulunuyor.

`readelf` ve `size` kayıtları bölüm büyüklüklerinde birbirini doğruluyor:

| Aynı feature set'inde önce → sonra | `.text` | `.rodata` | `.eh_frame` | `.data.rel.ro` | Stripped dosya |
|---|---:|---:|---:|---:|---:|
| entry-default → final-default | 1.899.100 → 1.862.684 B | 131.348 → 130.132 B | 270.796 → 265.480 B | 66.808 → 65.448 B | 2.742.648 → 2.695.792 B |
| entry-all → final-all | 11.105.340 → 11.065.916 B | 867.580 → 865.660 B | 1.233.616 → 1.228.296 B | 496.296 → 495.160 B | 16.251.928 → 16.191.128 B |

Bu bölüm/dosya farkları bütün `app.rs` yamasının statik sonucudur; tek başına
CORS'a byte düzeyinde yüklenmiyor. RSS tasarrufu olarak sunulmuyor ve hiçbir
RSS hedefinden çıkarılmıyor. Sembol grupları generic tür adları ve drop glue
ile örtüşebildiğinden grup toplamları birbirine eklenmiyor; her grup içinde
adres aralıklarının birleşimi alias çift sayımını önlüyor.

## Kanıt ve yeniden hesaplama

[`startup-mechanisms-v2.json`](startup-mechanisms-v2.json) 42 girdi kaydının SHA256'sını, her seçilen
DHAT point'i için JSON pointer / canonical SHA256, tam stack SHA256'sını ve
ilgili frame pointer / SHA256'sını içeriyor. Native CORS sembolleri için ham
`nm` satır numarası ve satır SHA256'sı saklanıyor. Daha ayrıntılı build
metadata envanteri `startup-mechanism-receipt.json` içinde korunuyor.

[`audit_startup_mechanisms.py`](tools/audit_startup_mechanisms.py) yalnız korunmuş kayıtları okur. Yeni, boş bir
çıktı klasörü kullanılarak aynı hesap yeniden üretilebilir:

```bash
python audit_startup_mechanisms.py --campaign /path/to/q1-campaign --out /new/audit-output
```

`entry-all` ELF artifact'i ile `entry-all-matched` binary SHA256'sı aynıdır;
eşleştirilmiş build recipe kontrolü üç-job matched kayıt üzerinden yapılıyor.
Final-all'ın prepared commit'i `146186c...`, final-default/active'in remote
commit'i `df6272d8...` olarak kayıtlıdır. Mevcut
`preflight/product-transport-receipt.json`, iki commit'in aynı ürün ağacını
(`4c7b003654a0c8dc6d8116c6aee3edd3e14d2316`) taşıdığını kaydeder. Eski build
ve test kayıtları değiştirilmedi. Serial runtime kampanyası sırasında binary
dosyaları tekrar hash'lenmedi; korunmuş build/profile/link kayıtlarının binary
kimlikleri karşılıklı doğrulandı.
