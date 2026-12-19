# agz-code ile kullanım

> Proje belleğinin bir parçası: [dizin ve güncel durum](README.md). 19 Aralık 2026 değerlendirmesi, `main` = `a24a6f7` ve agz-code `agz-native` 0.1.0-alpha.84 kaynağı üzerinden.

## Soru

APIKit, AGZ Yazılım'ın masaüstü ajan ürünü agz-code içinde kullanılabilir mi?

## Değerlendirme

| Yer | Karar | Gerekçe |
|---|---|---|
| agz-code ajanlarının Rust API geliştirmesi (beceri veya eklenti) | Uygun | APIKit açıkça kodlama ajanlarını hedefliyor: `discover --section ... --json` ile bağlam, `new` / `add` / `generate` ile iskelet, `test --all --json` ile sürümlü rapor (`report_version: 1`) ve çıkış kodları (0 başarı, 1 test hatası, 2 eksik kapsam, 3 çalışma hatası). Bu, ajanın işi bitirmeden önce gerçek denetim yapma kuralıyla örtüşüyor. Paketler yayımlanmadığı için üretilen proje `new --apikit-rev <commit>` ile sabit bir Git commit'ine bağlanmalı. |
| agz-native (agz-code'un Rust motoru) | Şimdilik uygun değil | Motorun HTTP yüzeyi doğrudan hyper ile yazılmış küçük bir dinleyici (`native/src/communication/listener.rs`): kendi WebSocket protokolü, yarıda kalan yüklemeyi sürdürebilen ek dosya yükleme, güncelleme, otomasyon webhook'u ve OAuth dönüşü; geri kalan istekler JS tarafına iletiliyor. APIKit bir REST/JSON uygulama çatısı; yayımlanmamış ve ADR 0035 gereği uyumluluk sözü vermiyor. agz-native bağımlılıkları sürüme tam sabitliyor ve yeni taşımayı yalnız ölçülmüş kazançla yapıyor; böyle bir ölçüm yok. |
| agz-code eklenti katalog servisi (`registry/`) | Uygun değil | Canlıdaki Node + Postgres servisi; Rust'a yeniden yazmanın ölçülmüş bir kazancı yok. |

## Yeniden bakma koşulu

APIKit sürüm çıkarıp (paket adı seçilmiş, `publish` açık, R1–R8 kapanmış) public API'si oturduğunda agz-native için yeniden değerlendirilebilir. O zaman bile karşılaştırma aynı davranışla yapılmalı: motorun WebSocket çerçeveleme, belirteçli kimlik doğrulama, sürdürülebilir yükleme ve kapasite sınırları korunarak.
