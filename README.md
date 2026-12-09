# APIKit

**Rust API geliştirme standartlarını tekrar yazmak yerine uygulayan, hafif ve modüler bir API altyapısı.**

APIKit HTTP motoru veya ORM değildir. Axum, Tower ve Tokio üzerinde uygulamanın ihtiyaç duyduğu ortak API davranışlarını tanımlar, kaynakları yönetir ve CLI üzerinden doğrular. İş mantığı ve veri modeli uygulamaya aittir.

> Durum: 0.2.0 genişletilmiş kaynak kodu (pre-alpha). İlk kaynak aktarımı derleme/test doğrulaması olmadan yapılmıştır; HTTP geliştirmelerinin doğrulama kapsamı ilgili PR'da belirtilir. Workspace ve tüm feature'lar için CI sonucu doğrulanmadan production-ready kabul edilmemelidir. Paket adı geçicidir; crates.io isim uygunluğu ve yayın lisansı kararlaştırılmamıştır. Tüm paketler `publish = false`.

## İlk uygulanan özellikler

- Tip güvenli, isimlendirilmiş kaynak kayıt sistemi; bağımlılık grafiği, sınırlı paralel topolojik başlangıç, required/optional davranışı, başarısız başlangıçta rollback ve ters sırada kapatma.
- Axum tabanlı API builder; endpoint envanteri, açık erişim politikası zorunluluğu, korumalı endpoint için yetkilendirici arayüzü.
- Merkezi HTTP istek akışı; istek ID'si, mutlak deadline, işbirlikçi iptal, eşzamanlı handler bütçeleri, body limiti ve yapılandırılmış izleme. RFC 9457 hata yanıtları; 404/405/413 ve extractor reddetmelerinde tutarlı normalizasyon.
- Graceful shutdown (SIGINT/SIGTERM); istek üzerine sağlık durumu ve kaynak tanılama.
- CLI: `routes`, `check`, `doctor`, `health`, `openapi`, `call`, `trace`, `test`, `serve`. In-process test sunucu/port gerektirmez; JSON raporları ve anlamlı exit code'lar.
- Harici hizmet gerektirmeyen örnek ürün API'si; lifecycle, HTTP ve CLI testleri; Linux/Windows CI.

Uygulanan, kısmen uygulanan ve planlanan özelliklerin ayrımı [ROADMAP.md](ROADMAP.md) ve [docs/FEATURES.md](docs/FEATURES.md) içindedir.

## 0.2.0 ile eklenenler

- **Resource lifecycle:** bağımsız kaynakları en fazla belirlenen paralellik kadar başlatma, gerekli kaynak başarısızlığında aynı grubun başarılı kardeşlerini de rollback etme; on-demand sağlık kontrolü, başarısız bağımlılığın bağlı kaynağın sağlığına yansıması. `Unprobed` durumunu gizleme. `resource_parallelism(4)` varsayılan, 1..=64 arası yapılandırılabilir.
- **Policy profiles:** isimli erişim, eşzamanlı handler ve deadline politikaları; birden fazla endpoint aynı kapasite havuzunu paylaşır. `route_with_limits` ile endpoint'e daha dar süre, eşzamanlılık ve body sınırları verilebilir. Üst sınırı genişleten override yapılandırma hatasıdır.
- **TaskSupervisor:** ayrı sahipli, sınırlı async görev grubu, işbirlikçi iptal ve süre sınırlı abort. Uygulama bunu sahiplenir ve resource shutdown sırasında çağırır; otomatik tüm uygulama görevlerini keşfetmez.
- **Validation:** `ValidatedJson`, `ValidatedQuery`, `ValidatedPath`; sınırlı offset sayfalama `PageQuery` ve `Page::from_overfetch`.
- **OpenAPI 3.1:** tek kayıt envanterinden `Contract` üzerinden şema ve operation ID eklenebilir. Şimdilik eksiksiz otomatik tip yansıması, security schemes ve şema testleri yok; üretilen belgenin metadata alt kümesi olduğu işaretlenir.
- **Opsiyonel adaptörler:** PostgreSQL / SQLite (SQLx), Moka bellek cache ve reqwest HTTP client. Bunlar kayıt edilmedikçe I/O başlamaz; default `apikit` feature setine dahil değiller.
- **CLI:** otomatik beklenen status, JSON pointer eşitliği, süre bütçesi, gerçek loopback HTTP, aşama izleme, versiyonlu JSON rapor, health ve OpenAPI çıktısı. Harici URL taraması veya üretim yazma testleri yok.

Örnekler ve sınırlar: [0.2.0 geliştirme kılavuzu](docs/V0.2-GUIDE.md).

HTTP politikasını `Config` → isimli `PolicyProfile` → endpoint `RequestLimits` sırası belirler. Belirtilmeyen limit üst seviyeden devralınır; süre ve kapasite yalnızca daraltılabilir. Profil kapasitesi paylaşılır, endpoint kapasitesi ayrıca uygulanır. Kapasite dolduğunda istek kuyrukta bekletilmeden 503 alır. Deadline yetkilendirme, body okuma, extractor ve handler için ortak süreyi sınırlar; her aşamada yeniden başlatılmaz. GET için tanımlanan erişim ve bütçe Axum'un HEAD davranışında da uygulanır.

`RequestContext` kalan süreyi, `RequestCancellation` işbirlikçi iptali uygulama koduna taşır. İstek future'ı bırakıldığında, süre dolduğunda veya yanıt hazır olduğunda iptal sinyali üretilir. Streaming yanıtın tamamı, bağlantı sayısı, CPU işleri ve önceden tamamlanmış dış yan etkiler bu garantinin dışında kalır. Yeni hata normalizasyonu özel düz metin/JSON 4xx–5xx gövdelerini genel problem yanıtına dönüştürür; kontrollü hata ayrıntıları için `ApiError` kullanılır. Uygulamanın açık `application/problem+json` yanıtları ve yerleşik readiness JSON sözleşmesi korunur.

## Başlangıç

Rust stable + Cargo kurulu olmalıdır. Depo kökünde:

```sh
cargo check --workspace --all-targets
cargo test --workspace --all-targets
cargo test --workspace --all-targets --all-features
cargo run -q -p quickstart -- routes
cargo run -q -p quickstart -- check
cargo run -q -p quickstart -- doctor --json
cargo run -q -p quickstart -- call GET /v1/products/1
cargo run -q -p quickstart -- test GET /v1/products/1 --assert-json /id=1 --json
cargo run -q -p quickstart -- test GET /v1/products/1 --local --assert-json /id=1 --json
cargo run -q -p quickstart -- trace GET /v1/products/1 --json
cargo run -q -p quickstart -- openapi --pretty
cargo run -q -p quickstart -- test --all --allow-write --json
cargo run -q -p quickstart -- serve --addr 127.0.0.1:8080
```

İlk çalıştırmada Cargo bağımlılıkları indirir ve derler. Sonraki testleri derlenmiş uygulama binary'si üzerinden de çalıştırabilirsin. İlk başarılı çözümlemeden sonra oluşacak `Cargo.lock` dosyasını repoya commit et. Bu pakette lockfile yoktur (Cargo çalıştırılamadı).

Bağımsız CLI'ı kurmak için:

```sh
cargo install --path crates/apikit-cli
apikit --bin quickstart routes
apikit --bin quickstart test GET /v1/products/1 --expect 200
apikit --bin quickstart test --all --allow-write --json
```

CLI aslında uygulama binary'sini Cargo ile çalıştırır. Uygulama `apikit_cli::run(api)` çağrısıyla bu komutları sunar. Bir dış CLI binary'sinin derlenmiş Rust router'ına kendiliğinden eriştiği varsayılmaz. Daha hızlı tekrarlar için `cargo build -p quickstart` sonrası `./target/debug/quickstart test ...` (Windows: `target\debug\quickstart.exe`) kullanılır.

## Uygulama arayüzü (mevcut kaynak kodu)

```rust
use apikit::prelude::*;

#[tokio::main]
async fn main() -> std::process::ExitCode {
    let api = Api::new("My API")
        .route(Endpoint::new(HttpMethod::Get, "/v1/hello", Access::Public, 200),
            || async { "hello" });
    std::process::ExitCode::from(apikit_cli::run(api).await)
}
```

Kaynak adaptörü, validation ve state kullanımı için [quickstart](examples/quickstart/src/main.rs) örneğine bak.

## CLI test sözleşmesi

- `call`: HTTP status, süre, request ID ve sınırlı yanıt gövdesi. Hassas yanıtlar stdout'a çıkabilir; sadece güvenli ortamlarda çalıştır.
- `test METHOD PATH [--expect STATUS]`: kayıtlı endpoint'in beklenen durum kodunu otomatik kullanır; override mümkündür. `--assert-json /id=1` ve `--max-ms 100` desteklenir. Negatif senaryolar da test edilebilir.
- `test --all`: public GET'lerde statik yol, diğer durumlarda tanımlı smoke fixture. Atlanan testler başarı sayılmaz. Tek `test --all` çalıştırmasında seçili kaynaklar ortaktır; case başına yeniden izolasyon henüz yoktur.
- Yazma istekleri için hem `--allow-write` hem uygulamanın gerçekten izole test kaynağı seçerek `.isolated_test_environment(true)` bildirmesi gerekir. Bu mekanizma sandbox değildir. GET semantiği uygulamanın sorumluluğudur.
- `--json`: CLI yapılandırılmış `report_version: 1` sonuç üretir; loglar stderr'e yönlendirilir. Uygulama/adaptörler stdout'u kirletmemelidir.
- Exit code: 0 başarı, 1 doğrulama/test hatası, 2 eksik kapsam/geçersiz kullanım, 3 çalışma veya kaynak hatası. Cargo launcher ve clap kendi hata kodlarını da üretebilir.

In-process test HTTP handler/middleware ve gerçek seçili bağımlılıkları çalıştırır; ağ, proxy, TLS, wire protocol veya iş kurallarının tamamını kanıtlamaz. Yerel gerçek HTTP testi `--local` ile desteklenir. Tam otomatik şema testleri, uzak canlı API ve watch modu roadmap'tedir.

## Tasarım dokümanları

- [ROADMAP.md](ROADMAP.md): tüm ürün yol haritası ve kabul kriterleri
- [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md): çalışma/derleme mimarisi
- [docs/FEATURES.md](docs/FEATURES.md): özellik ve kapsam matrisi
- [docs/TESTING.md](docs/TESTING.md): test ve performans stratejisi
- [docs/SECURITY.md](docs/SECURITY.md): güvenlik varsayımları ve sınırlar
- [docs/adr](docs/adr): mimari karar kayıtları
- [AGENTS.md](AGENTS.md): kodlama ajanlarının uyması gereken geliştirme kuralları

## İlk GitHub commit

Arşivi aç, `apikit` klasörünü depo kökü yap. `cargo fmt --all`, `cargo check --workspace --all-targets`, `cargo test --workspace --all-targets` çalıştır. Lockfile'ı ekle ve CI'ı incele. Lisans ve yayımlama kararı ürün sahibine aittir; şimdilik kaynak kodu otomatik yayımlanmaz.
