# APIKit

**Rust API geliştirme standartlarını tekrar yazmak yerine uygulayan, hafif ve modüler bir API altyapısı.**

APIKit HTTP motoru veya ORM değildir. Axum, Tower ve Tokio üzerinde uygulamanın ihtiyaç duyduğu ortak API davranışlarını tanımlar, kaynakları yönetir ve CLI üzerinden doğrular. İş mantığı ve veri modeli uygulamaya aittir.

> Durum: 0.2.0 pre-alpha. Core yaşam döngüsü ve görev sahipliği olgunlaştırılıyor; doğrulama kapsamı ve açık engeller [VERIFICATION.md](VERIFICATION.md) içinde tutulur. P0 kabul kapısı henüz tamamlanmadı; production-ready kabul edilmemelidir. Paket adı geçicidir; crates.io isim uygunluğu ve yayın lisansı kararlaştırılmamıştır. Tüm paketler `publish = false`.

## İlk uygulanan özellikler

- Tip güvenli, isimlendirilmiş kaynak kayıt sistemi; bağımlılık grafiği, sınırlı paralel topolojik başlangıç, required/optional davranışı, başarısız başlangıçta rollback ve ters sırada kapatma.
- Axum tabanlı API builder; endpoint envanteri, açık erişim politikası zorunluluğu, korumalı endpoint için yetkilendirici arayüzü.
- JSON doğrulama extractor'ı ve RFC 9457 biçimli kontrollü hata yanıtları; istek ID'si, deadline bağlamı, eşzamanlı handler bütçesi, body limiti ve yapılandırılmış loglar.
- Graceful shutdown (SIGINT/SIGTERM); istek üzerine sağlık durumu ve kaynak tanılama.
- CLI: `routes`, `check`, `doctor`, `health`, `openapi`, `call`, `trace`, `test`, `serve`. In-process test sunucu/port gerektirmez; JSON raporları ve anlamlı exit code'lar.
- Harici hizmet gerektirmeyen örnek ürün API'si; lifecycle, HTTP ve CLI testleri; Linux/Windows CI.

Uygulanan, kısmen uygulanan ve planlanan özelliklerin ayrımı [ROADMAP.md](ROADMAP.md) ve [docs/FEATURES.md](docs/FEATURES.md) içindedir.

## 0.2.0 ile eklenenler

- **Resource lifecycle:** sınırlı paralel başlangıç, iptal edilen startup çağrısı ve teslim edilemeyen sonuç için rollback; bütün başlangıcı ve bütün kapanışı kapsayan ayrı global bütçeler. Başarılı kardeşler rollback'e dahil edilir; adapter panic'leri ve kapatma hataları ayrıştırılır. Core `ResourceGraph` üzerinde startup/shutdown varsayılanı ayrı ayrı 30 saniyedir. `resource_parallelism(4)` varsayılan, 1..=64 arası yapılandırılabilir.
- **Sağlık ve toparlanma:** başlangıç raporu korunur; `states()` son durum/geçiş nedenini, `HealthView::probe()` güncel bağımlılık sağlığını sunar. `ResourceSpec::recovery_timeout(...)` ile etkinleştirilen `HealthView::recover(name)`, mevcut handle üzerinde tek deneme ve ardından sağlık doğrulaması yapar. Otomatik polling/retry ve handle değiştirme henüz yoktur.
- **Policy profiles:** isimli erişim, eşzamanlı handler ve deadline politikaları; birden fazla endpoint aynı kapasite havuzunu paylaşır. Global bütçeden daha geniş limit tanımlanamaz.
- **TaskSupervisor:** isimlendirilmiş sahip/görev kimliği, sınırlı görev ve sonuç kapasitesi, hata/panic/timeout raporları, işbirlikçi iptal ve mutlak kapanış deadline'ı. Yeni görev kabulünü kapatma ve kardeşleri hata halinde iptal etme açık politikalardır. Görev tamamlanınca veya düşürülünce ona ait iptal token'ı da iptal edilir. Uygulama supervisor'ı sahiplenir ve kapanışta drain eder.
- **Validation:** `ValidatedJson`, `ValidatedQuery`, `ValidatedPath`; sınırlı offset sayfalama `PageQuery` ve `Page::from_overfetch`.
- **OpenAPI 3.1:** tek kayıt envanterinden `Contract` üzerinden şema ve operation ID eklenebilir. Şimdilik eksiksiz otomatik tip yansıması, security schemes ve şema testleri yok; üretilen belgenin metadata alt kümesi olduğu işaretlenir.
- **Opsiyonel adaptörler:** PostgreSQL / SQLite (SQLx), Moka bellek cache ve reqwest HTTP client. Bunlar kayıt edilmedikçe I/O başlamaz; default `apikit` feature setine dahil değiller.
- **CLI:** otomatik beklenen status, JSON pointer eşitliği, süre bütçesi, gerçek loopback HTTP, aşama izleme, versiyonlu JSON rapor, health ve OpenAPI çıktısı. Harici URL taraması veya üretim yazma testleri yok.

Örnekler ve sınırlar: [0.2.0 geliştirme kılavuzu](docs/V0.2-GUIDE.md).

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

İlk çalıştırmada Cargo bağımlılıkları indirir ve derler. Sonraki testleri derlenmiş uygulama binary'si üzerinden de çalıştırabilirsin. Cargo tarafından üretilen `Cargo.lock` depoda tutulur; CI bağımlılık değişikliklerini sessizce çözümlememek için `--locked` kullanır.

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

## Core geliştirmesi

Yaşam döngüsü bütçeleri, iptal/rollback sınırları ve supervisor kullanım örnekleri [core kılavuzunda](docs/CORE-LIFECYCLE.md), kararlar [ADR 0006](docs/adr/0006-core-lifecycle-supervision.md) içinde açıklanır. Core format/test/Clippy işleri diğer crate'lerden bağımsız CI'da çalışır; ortak workspace ve entegrasyon kapıları korunur. Lisans ve yayımlama kararı ürün sahibine aittir; kaynak kodu otomatik yayımlanmaz.
