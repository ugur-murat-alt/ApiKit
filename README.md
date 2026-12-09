# APIKit

**Rust API geliştirme standartlarını tekrar yazmak yerine uygulayan, hafif ve modüler bir API altyapısı.**

APIKit HTTP motoru veya ORM değildir. Axum, Tower ve Tokio üzerinde uygulamanın ihtiyaç duyduğu ortak API davranışlarını tanımlar, kaynakları yönetir ve CLI üzerinden doğrular. İş mantığı ve veri modeli uygulamaya aittir.

> Durum: 0.2.0 genişletilmiş kaynak kodu (pre-alpha). Bu teslimatta Rust derleyicisi ve crates.io erişimi olmadığından Cargo derlemesi/testleri çalıştırılmadı. İlk CI sonucu doğrulanmadan production-ready kabul edilmemelidir. Paket adı geçicidir; crates.io isim uygunluğu ve yayın lisansı kararlaştırılmamıştır. Tüm paketler `publish = false`.

## İlk uygulanan özellikler

- Tip güvenli, isimlendirilmiş kaynak kayıt sistemi; bağımlılık grafiği, sınırlı paralel topolojik başlangıç, required/optional davranışı, başarısız başlangıçta rollback ve ters sırada kapatma.
- Axum tabanlı API builder; endpoint envanteri, açık erişim politikası zorunluluğu, korumalı endpoint için yetkilendirici arayüzü.
- JSON doğrulama extractor'ı ve RFC 9457 biçimli kontrollü hata yanıtları; istek ID'si, deadline bağlamı, eşzamanlı handler bütçesi, body limiti ve yapılandırılmış loglar.
- Graceful shutdown (SIGINT/SIGTERM); istek üzerine sağlık durumu ve kaynak tanılama.
- CLI: `routes`, `check`, `doctor`, `health`, `openapi`, `call`, `trace`, `test`, `serve`. In-process test sunucu/port gerektirmez; JSON raporları ve anlamlı exit code'lar.
- Harici hizmet gerektirmeyen örnek ürün API'si; lifecycle, HTTP ve CLI testleri; Linux/Windows CI.

Uygulanan, kısmen uygulanan ve planlanan özelliklerin ayrımı [ROADMAP.md](ROADMAP.md) ve [docs/FEATURES.md](docs/FEATURES.md) içindedir.

## 0.2.0 ile eklenenler

- **Resource lifecycle:** bağımsız kaynakları en fazla belirlenen paralellik kadar başlatma, gerekli kaynak başarısızlığında aynı grubun başarılı kardeşlerini de rollback etme; on-demand sağlık kontrolü, başarısız bağımlılığın bağlı kaynağın sağlığına yansıması. `Unprobed` durumunu gizleme. `resource_parallelism(4)` varsayılan, 1..=64 arası yapılandırılabilir.
- **Policy profiles:** isimli erişim, eşzamanlı handler ve deadline politikaları; birden fazla endpoint aynı kapasite havuzunu paylaşır. Global bütçeden daha geniş limit tanımlanamaz.
- **TaskSupervisor:** ayrı sahipli, sınırlı async görev grubu, işbirlikçi iptal ve süre sınırlı abort. Uygulama bunu sahiplenir ve resource shutdown sırasında çağırır; otomatik tüm uygulama görevlerini keşfetmez.
- **Validation:** `ValidatedJson`, `ValidatedQuery`, `ValidatedPath`; sınırlı offset sayfalama `PageQuery` ve `Page::from_overfetch`.
- **OpenAPI 3.1:** tek kayıt envanterinden `Contract` üzerinden şema ve operation ID eklenebilir. Eksiksiz otomatik tip yansıması, security schemes ve şemadan otomatik test üretimi henüz yok; CLI kayıtlı yanıt şemasını gerçek yanıt üzerinde doğrular.
- **Opsiyonel adaptörler:** PostgreSQL / SQLite (SQLx), Moka bellek cache ve reqwest HTTP client. Bunlar kayıt edilmedikçe I/O başlamaz; default `apikit` feature setine dahil değiller.
- **CLI:** pozitif/negatif fixture kayıtları, vaka başına factory izolasyonu, header ve environment secret referansları, JSON pointer/header/yanıt şeması kontrolleri, sahipli loopback HTTP, sürümlü rapor ve watch/değişiklik seçimi temeli. Kullanım ve sınırlar: [CLI ve test runner](docs/CLI-RUNNER.md).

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

İlk çalıştırmada Cargo bağımlılıkları indirir ve derler. Sonraki testleri derlenmiş uygulama binary'si üzerinden de çalıştırabilirsin. İlk başarılı çözümlemeden sonra oluşacak `Cargo.lock` dosyasını repoya commit et. Bu pakette lockfile yoktur (Cargo çalıştırılamadı).

Bağımsız CLI'ı kurmak için:

```sh
cargo install --path crates/apikit-cli
apikit --bin quickstart routes
apikit --bin quickstart test GET /v1/products/1 --expect 200
apikit --bin quickstart test --all --allow-write --json
```

Launcher uygulamayı Cargo ile derleyip doğrulanmış artifact'i çalıştırır; derleme başarısızsa eski binary'yi çalıştırmaz. Uygulama `apikit_cli::run(api)` veya vaka başına yeni kaynak kuran `apikit_cli::run_with_factory(factory, suite)` çağrısıyla komutları sunar. Daha hızlı tekrarlar için derlenmiş `./target/debug/quickstart test ...` (Windows: `target\debug\quickstart.exe`) kullanılabilir.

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

- `call`: HTTP status, süre, request ID ve sınırlı yanıt gövdesi. Çözümlenen secret değerleri ve yaygın hassas JSON alanları maskelenir; uygulamaya özgü diğer veriler çıktı olabilir.
- `test METHOD PATH [--expect STATUS]`: beklenen status'u endpoint'ten alır. `--assert-json`, `--assert-header`, `--schema`, `--max-ms` ve `--timeout-ms` destekler. Kayıtlı başarı şeması otomatik kontrol edilir; negatif durumlara başarı şeması uygulanmaz. `--raw-body` gerçek extractor üzerinden hatalı JSON testi sağlar.
- `test --all`: kayıtlı pozitif/negatif fixture'ları ve eksik pozitif kapsam için smoke vakalarını çalıştırır. `--fixtures FILE`, `--case ID`, `--list` desteklenir. Atlanan testler görünürdür ve başarı sayılmaz. Quickstart factory kullanır; her vaka kaynaklarını başlatıp kapatır. Eski `run(Api)` girişi ortak lifecycle davranışını korur ve raporda `isolation: "shared"` yazar.
- `--header NAME=VALUE`, `--header-env NAME=ENV`, `--bearer-env ENV`: gerçek request/middleware üzerinden header ve auth. Hassas header'larda düz metin kabul edilmez; referanslar çalıştırma sırasında çözülür.
- Yazma istekleri hem `--allow-write` hem gerçekten izole kaynak seçen uygulamanın `.isolated_test_environment(true)` bildirimini gerektirir. Negatif testlerde de bu koşul geçerlidir; bu mekanizma sandbox değildir.
- `test --all --changed PATH`: ancak tamlığı açıkça beyan edilen bağımlılık eşlemesi güvenilir olduğunda daraltır; eksik, ortak veya bilinmeyen değişiklikte tüm envanteri seçer. `apikit --bin quickstart watch -- test --all --json` yeniden derleyip çalıştırır; watch temeli her değişimde tüm suite'e döner.
- `--json`: `report_version: 1`, `command`, `ok`, `exit_code` alanları tutarlıdır. Test raporu seçim nedenini, atlanan vakaları, assertion ve lifecycle hatalarını içerir. Normal komut tek JSON, sürekli watch satır başına JSON üretir. Loglar stderr'e gider; uygulama/adaptör stdout'u rapor kanalıdır.
- Exit code: 0 başarı, 1 doğrulama/test hatası, 2 eksik kapsam/geçersiz kullanım, 3 çalışma/derleme/kaynak hatası. Test önceliği 3 > 1 > 2 > 0. `doctor`/`health`, yalnız başlangıç kanıtı olan `Unprobed` kaynakları eksik doğrulama (2) sayar.

In-process test gerçek handler/middleware ve seçili bağımlılıkları çalıştırır; tek başına iş kurallarının tamamını kanıtlamaz. `--local` sahipli tek HTTP/1 loopback bağlantısı kullanır. Uzak canlı API, TLS/proxy testleri, request şemasından otomatik test üretimi ve otomatik Rust bağımlılık analizi bu kapsamda yoktur.

```sh
./target/debug/quickstart test --all --fixtures examples/quickstart/fixtures/test-suite.json --allow-write --json
./target/debug/quickstart test --case products.missing --json
./target/debug/quickstart test --list --json
apikit --bin quickstart watch --once -- test --all --allow-write --json
```

Fixture örneği aynı ürün ID'sini iki ayrı vakada oluşturur; her vakada yeni in-memory kaynak kurulduğu için ikisi de 201 bekler. Ortak kalıcı veya production kaynağı seçen factory izolasyon sağlamış sayılmaz.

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
