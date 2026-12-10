# API sözleşmeleri, sürümleme ve çalışma zamanı doğrulaması

Route registry tek sözleşme kaynağıdır. Macro, builder, OpenAPI, CLI ve SDK
araçları aynı Endpoint/Contract metadata'sını kullanır. Sözleşme snapshot/SDK
komutları [araç kılavuzunda](CONTRACT-TOOLING.md), cursor/filter/sort API'si
[sayfalama kılavuzunda](PAGINATION.md), kararlar [ADR 0015'te](adr/0015-contract-evolution-sdk-pagination.md).

## Sürümleme

```rust
use apikit::prelude::*;

let v1 = ApiVersion::new(1)?;
let api = Api::new("Orders").version("1.4.0").path_versioning()
    .route(
        Endpoint::new(HttpMethod::Get, "/v1/orders", Access::Public, 200)
            .contract(Contract::default().version(v1)),
        || async { "orders" },
    );
# Ok::<(), apikit::AppError>(())
```

`Api::version` OpenAPI belgesinin yayın sürümüdür. `ApiVersion` URL'deki pozitif
major sürümdür. Bildirilen major ile route'un ilk `/vN` bölümü eşleşmelidir.
`path_versioning()` uygulamanın bütün kayıtlı route'larında sürüm bildirimi ister;
yerleşik health route'ları kapsam dışıdır. Eski uygulamalar bu politikayı
etkinleştirmek zorunda değildir. Macro karşılığı `version = 1` niteliğidir.

Uyumlu alan/endpoint eklemeleri eski istemcileri korur. Kırıcı değişiklikte yeni
major URL ekleyip önceki endpoint'i geçiş boyunca koruyun; belge sürümünü artırmak
CI'daki kırıcı değişiklik sonucunu kendiliğinden kabul etmez. Operation ID,
paylaşılan tip ve status/media sözleşmelerini istemci API'sinin parçası sayın.

## Deprecation ve sunset

```rust
use apikit::{Contract, Deprecation};

let contract = Contract::default().deprecation(
    Deprecation::new(1_893_456_000)
        .sunset(1_909_180_800)
        .link("https://docs.example.com/api/migrate-v2"),
);
```

Tarihler Unix saniyesidir. `Deprecation` structured-field date (`@...`), `Sunset`
HTTP-date olarak gönderilir; `Link` belgelendirmeyi gösterir. Sunset başlangıçtan
önce olamaz; tarih ve URL denetimleri kaynaklar başlatılmadan yapılır. Aynı
bildirimler OpenAPI operation ve response header metadata'sına yazılır. GET,
HEAD, auth hatası, cache/replay ve 304 gibi yönetilen yanıtlar aynı bildirimi
alır. Tarih geçince route otomatik kapatılmaz; erişim ve davranış değişmez.
Eski `.deprecated()` yalnız OpenAPI bool'u üretmeye devam eder; tarihi olmayan
bu çağrı için bir zaman bilgisi uydurulmaz.

## Opsiyonel şema denetimi

Cargo'da `apikit` için `schema-validation` feature'ını etkinleştirin ve uygulamaya
`.schema_validation(SchemaValidation::default())` ekleyin. Yalnız feature'ın
açılması çalışma zamanında doğrulama başlatmaz. `SchemaValidation::new(bytes)`
1 byte–16 MiB arası gövde üst sınırı seçer; varsayılan 1 MiB'dir. Request için
uygulama/endpoint body sınırı ayrıca daraltıcıdır.
4xx/5xx `application/problem+json` yanıtları en az 4 KiB okuma bütçesi kullanır;
böylece küçük payload limitlerinde framework'ün 413 gibi hata yanıtları korunur.
Bu istisna isteklere veya başarı yanıtlarına uygulanmaz. Problem gövdesi yine
şema, HTTP status, node/derinlik ve `max(seçili limit, 4 KiB)` byte sınırıyla denetlenir.

Şemalar aynı registry'den alınarak jsonschema ile offline Draft 2020-12 olarak
başlangıçta derlenir. Ağ/dosya schema retrieval kapalıdır; yalnız yerel JSON
pointer referansları desteklenir. Format denetimi açık, bilinmeyen formatlar
hata, regex backtracking sınırlıdır. Şema belgeleri 1 MiB/16.384 node/64 derinlikle
sınırlıdır. Runtime instance'ları seçili wire byte sınırına ve bağımsız
16.384 node/64 derinlik sınırına tabidir.

İstek sırası mevcut admission/global quota → authentication/authorization → scoped quota →
registered JSON gövde kontrolü → cache/idempotency/handler akışını izler. Handler'a
ulaşan byte'lar yeniden üretilmez; okunan gövde aynı içerikle devredilir. Hatalı
JSON 400, yanlış media 415, şema uyuşmazlığı 422, body sınırı 413 olur. Optional
JSON'da Content-Type yokluğu yokluk sayılır; JSON header'ı ile boş/bozuk gövde
geçerli bir optional değer sayılmaz.

Origin yanıtı cache/idempotency kaydından önce kontrol edilir; cache/replay'den
dönen gövde de mevcut sözleşmeyle kontrol edilir. Declared JSON, `text/plain` ve
`text/html` kendi decoder'larıyla denetlenir. Yanlış status/media/gövde, içeriği
ifşa etmeyen `response_contract_violation` kodlu 500 ve `Cache-Control: no-store`
üretir. Açık gövde şeması olmayan başarı yalnız status sözleşmesidir; otomatik
şema tahmini yapılmaz. HEAD gövde kontrolü uygulanmaz; GET/HEAD 304 yanıtı
protokol gereği gövdesizdir. Framework'ün deadline/admission hataları mevcut
kontrollü RFC 9457 üreticisinden gelir.

Bütün body okumaları mevcut OperationContext içindedir. Yeni task, kuyruk veya
süre bütçesi yoktur; yanıt doğrulaması dahil son aşamada principal süresi tekrar
kontrol edilir. Query/path dönüştürmesi ve iş kuralı doğrulaması mevcut tipli
extractor'ların ve uygulamanın sorumluluğundadır. Stream/binary/compressed body,
harici/dynamic schema referansı ve uygulama iş kuralları bu dilimin dışındadır.
Bu özellik, tamamlanmış veritabanı/yazma etkilerini geri almaz.

## İstemci sınırları

Üretilen Rust/TypeScript SDK'ları gerçek quickstart üzerinden CI'da derlenir ve
çalıştırılır; bu kanıt test edilen sözleşme şekillerine aittir. TypeScript
`number` tüm `u64` değerlerini kayıpsız taşıyamaz. Büyük kimlikleri decimal string
olarak sunmak gerekiyorsa bunun sunucu ve OpenAPI modelinde açık olması gerekir.
SDK üretimi paket yayını, npm/crates.io yükleme veya tüketici projesine otomatik
kurulum yapmaz.
