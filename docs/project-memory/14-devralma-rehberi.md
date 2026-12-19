# Projeyi devralma rehberi

> Proje belleğinin bir parçası: [dizin ve güncel durum](README.md). İçerik 16 Aralık 2026 kaydıdır (inceleme ağacı `46cefa3`); sonraki tarihli eklemeler kendi tarihleriyle işaretlidir.

## 17. Projeyi devralma rehberi

### 17.1 İlk on dakikada okunacaklar

1. [Dizindeki](README.md) sürüm tablosuna bak. `main` ve #52’nin güncel durumunu karşılaştır. Özellikle yeni birleşmiş işler varsa eski ölçümleri yeni commitlere mal etme.
2. [AGENTS.md](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/AGENTS.md), [README](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/README.md), [yol haritası](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/ROADMAP.md), [ürün hedefleri](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/docs/PRODUCT-TARGETS.md) ve [özellik listesi](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/docs/FEATURES.md) arasındaki tarihleri karşılaştır.
3. Uygulama geliştiriyorsan [ajan rehberine](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/docs/AGENT-GUIDE.md) ve derlenmiş envantere git. Çekirdeği değiştiriyorsan [mimariyi](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/docs/ARCHITECTURE.md) ve ilgili ADR’yi oku.
4. İşe başlamadan hangi davranışı koruyacağını ve hangi karşılaştırmanın iddiayı çürüteceğini bir cümleyle yaz.
5. Ölçülebilir küçük bir değişiklik uygula. Önce işlevi, sonra maliyeti doğrula. Kötü çıkan adayı açıklamasıyla sakla, gereksiz ham dosyaları kaynak ağacına ekleme.

### 17.2 İlk kontrol komutları

Depo kökünde, gerekli Rust araçları bulunan temiz bir çalışma alanı için başlangıç örneği. Bu komutlar yayın yapmaz. Kapsamlı servis, CI ve tarayıcı kontrollerini tek başına karşılamaz.

```sh
git status --short --branch
git rev-parse HEAD
git log -5 --oneline
git ls-remote origin refs/heads/main refs/pull/52/head
rustc --version
cargo --version
cargo fmt --all -- --check
cargo check --locked --workspace
cargo test --locked --workspace --all-targets
cargo test --locked --workspace --all-targets --all-features
cargo clippy --locked --workspace --all-targets --all-features -- -D warnings
```

Uygulama düzeyinde ilk keşif için Unix ortamındaki örnek yol aşağıdadır. Windows’ta uygun yürütülebilir dosya yolunu kullan.

```sh
cargo build --locked -p quickstart
target/debug/quickstart discover --section endpoints,policies,tests --json
target/debug/quickstart discover --section resources,features --json
target/debug/quickstart check --json
target/debug/quickstart test --case products.missing --json
```

Daha geniş kabul için [CI iş akışlarını](https://github.com/ugur-murat-alt/ApiKit/tree/46cefa30e2d14250fa3fa80535e341dc25c338ef/.github/workflows), [test rehberini](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/docs/TESTING.md), [performans yöntemini](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/docs/PERFORMANCE.md) ve görevle ilgili bağımsız örneklerin manifestlerini kontrol et. Gerçek veri yazan testler yalnızca sahip olunan, izole edilmiş kaynaklarla çalışmalı. Basit, önceden derlenmiş ve dış servissiz bir testte komut başlangıcından tam rapora kadar bir saniyenin altı ürün hedefidir. Bütün komutların bunu başardığına dair genel bir sonuç yok.

### 17.3 Kopyalanabilir oturum özeti

> APIKit, insanlar ve kodlama ajanları için modüler Rust API altyapısıdır. Ana değer tekrarlanan uygulama işini azaltmak, davranış ve sahiplik garantilerini korumak, aynı işi yapan Axum karşısında ölçülebilir üstünlük sağlamaktır. 16 Aralık 2026 kaydında ana dal #51, aday #52 / 46cefa3’tür. Önce güncel durumu yenile. Adayın altı iş akışı geçti. Eşdeğer Axum’a göre public CPU ve tahsis avantajı var. RSS, işlem hacmi, P99, küçük yükleme CPU’su, SQLite, gerçek üretim kurtarması ve kullanıcı verimliliği açık. E1, E2 ve Q1 ölçümlerinin kontrol sürümlerini karıştırma. Bir değişiklikte önce eşdeğer davranışı, sonra kaynak ve hız sonuçlarını göster. İlk paket adı çakışıyor. Yayın onaylanmadı.

**19 Aralık güncel özeti.** Yukarıdaki özet 16 Aralık'ı anlatır. 19 Aralık'ta ana dal `a24a6f7`'dir: #52 17 Aralık'ta `46cefa3` ucuyla birleşti, açık PR yok. Ölçüm ve açık konu listesi değişmedi; yayın ve paket adı kararı hâlâ açık.

### 17.4 Belirli bir problemde kodu nereden okumalı?

Aşağıdaki bağlantılar incelenen committeki başlangıç noktalarıdır. Bağlantılar çevrimdışı kullanıldığında proje kökünde aynı dosya veya dizin adını aramak yeterlidir.

| Belirti veya değişiklik | Önce incelenecek kaynak | Yanında kontrol edilecek davranış |
|---|---|---|
| Kaynak açılışta takılıyor veya kapanmıyor | [apikit-core/src/resource.rs](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/crates/apikit-core/src/resource.rs) ve [tasks.rs](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/crates/apikit-core/src/tasks.rs) | Kısmi başlatma, bağımlılık sırası, geri alma ve görevlerin tamamlanması |
| Bekleyen işlem iptal edilmiyor | [apikit-core/src/operation.rs](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/crates/apikit-core/src/operation.rs) | Aynı future, mutlak süre, ilk yoklama ve bırakılma sırası |
| Route kaydı veya RSS değişti | [apikit/src/app.rs](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/crates/apikit/src/app.rs) ve [request.rs](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/crates/apikit/src/request.rs) | Başlangıç planları, varsayılan 404/405, HEAD ve gövde sahipliği |
| Handler ve SDK farklı davranıyor | [contract.rs](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/crates/apikit/src/contract.rs), [discovery.rs](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/crates/apikit/src/discovery.rs), [headers.rs](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/crates/apikit/src/headers.rs) | Metadata, gerçek girdi ve dış istemci aynı isteği oluşturabiliyor mu? |
| Akışta beklenen kapasite boşalmıyor | [byte_streams.rs](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/crates/apikit/src/byte_streams.rs), [byte_streams/](https://github.com/ugur-murat-alt/ApiKit/tree/46cefa30e2d14250fa3fa80535e341dc25c338ef/crates/apikit/src/byte_streams) ve [realtime/websocket.rs](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/crates/apikit/src/realtime/websocket.rs) | Veri parçasının son sahibi, izinler, kuyruk ve iptal |
| Dış teslim sonucu kayboluyor | [outbox/](https://github.com/ugur-murat-alt/ApiKit/tree/46cefa30e2d14250fa3fa80535e341dc25c338ef/crates/apikit/src/outbox), [webhooks.rs](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/crates/apikit/src/webhooks.rs) ve [run_outbox_probe.py](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/benchmarks/run_outbox_probe.py) | İşlem, olay, alıcı kaydı, teslim sahibi ve sonucun uzlaştırılması |
| Performans karşılaştırması beklenmedik çıktı | [build.py](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/benchmarks/build.py), [run.py](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/benchmarks/run.py) ve [run_byte_streams.py](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/benchmarks/run_byte_streams.py) | Sabit girdi, derleme kimliği, doğru kontrol ve tamamlanmış iş |
| Kullanılmayan bir özellik maliyet getiriyor | [profile_feature_idle.py](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/benchmarks/profile_feature_idle.py) ve [check_disabled_modules.py](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/benchmarks/check_disabled_modules.py) | Derleme bağımlılığı, dinlemeye kadar süre, idle ve aktif RSS ayrı mı? |

### 17.5 Bundan sonra bu dosya nasıl güncellenmeli?

Her önemli çalışmada aşağıdaki kaydı tarih sırasıyla ekle. Yeni kanıt bir değerlendirmeyi değiştiriyorsa ilk kaydı sessizce değiştirmek yerine hangi koşulun değiştiğini belirt.

```md
### YYYY-AA-GG · PR veya çalışma adı
- Başlangıç SHA ve son SHA
- Kullanıcı ihtiyacı, değiştirilecek davranış ve korunacak garantiler
- Hipotez ve karşılaştırma uygulaması
- Uygulanan değişiklik ve etkilenen tüketiciler
- Çalışma ortamı, derleme ayarları, yük, tekrar ve hata sayısı
- Önceki değer, yeni değer, birim, belirsizlik aralığı
- Başarısız deneme veya geri alınan seçenek
- İşlevsel sonuç, kalan risk ve karar
- Kod, test, rapor ve geri yüklenebilir kanıt bağlantıları
```
