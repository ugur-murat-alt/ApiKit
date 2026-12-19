# Yayın kararı, paket adı ve engeller

> Proje belleğinin bir parçası: [dizin ve güncel durum](README.md). İçerik 16 Aralık 2026 kaydıdır (inceleme ağacı `46cefa3`); sonraki tarihli eklemeler kendi tarihleriyle işaretlidir.

## 15. Yayın kararı, paket adı ve engeller

### 15.1 16 Aralık tarihindeki karar

**Yayın yapılmadı.** İlk sürüm için “hiçbir iyileştirme kalmasın” ölçütü pratikte sonlu bir kontrol listesi sağlamaz. Daha işe yarayan ayrım, açıklanmış bir kapsamda kullanıcının hangi davranışlara güvenebileceği, hangilerinin deneysel kaldığı ve hangi açıkların yayın öncesi zorunlu olduğudur. Bu ayrım mevcut ürün hedeflerini düşürmez.

Son #52 kaydındaki yerel doğrulamalar çalışma alanında 515 başarılı ve 1 atlanan test, APIKit tüm özelliklerle 591 başarılı ve 41 atlanan test içeriyor. İki küme örtüşüyor. Toplanıp benzersiz test sayısı olarak sunulamaz. Ayrı byte ve birleşik byte/WebSocket kontrollerinde 21 ve 16 test, ölçüm araçlarında 105 test geçti. Bu sayılar önceki çalışma kanıtlarıdır. Bu belleği hazırlarken bütün Rust testleri yeniden çalıştırılmadı.

| #52 üzerindeki GitHub iş akışı | Son incelenen sonuç |
|---|---|
| [Rust CI](https://github.com/ugur-murat-alt/ApiKit/actions/runs/49842875142) | Başarılı |
| [Security and compatibility](https://github.com/ugur-murat-alt/ApiKit/actions/runs/49842874932) | Başarılı |
| [Performance and allocation baseline](https://github.com/ugur-murat-alt/ApiKit/actions/runs/49842875037) | Başarılı, bazı hedefler belirsiz veya kaçırılmış |
| [Identity reference acceptance](https://github.com/ugur-murat-alt/ApiKit/actions/runs/49842875257) | Başarılı |
| [Contract and SDK](https://github.com/ugur-murat-alt/ApiKit/actions/runs/49842875174) | Başarılı |
| [Orders reference API](https://github.com/ugur-murat-alt/ApiKit/actions/runs/49842875307) | İlgili işin tekrarı sonrasında başarılı |

Önceki yayın değerlendirmesinde kaynak hazırlama aracının 10 testi geçti. Aynı kaynak iki kez paketlendi ve SHA-256 eşleşti. `46cefa3` için kaynak arşivinin özeti `dba5459c6e86b440839dad80a13d8cdd4f769b59ece57a2b248888775c764b28` idi. Hazırlama çıktısında `production_accepted=false` ve `publication_authorized=false` kaldı. Aynı ortamda kaynak dosyalarının eşleşmesi, farklı ortamlarda bağımsız ikili derlemenin ve imzalı dağıtımın kanıtı değildir.

### 15.2 crates.io ad çakışması

16 Aralık kontrolünde [apikit kayıt bilgisi](https://crates.io/api/v1/crates/apikit), mevcut `0.2.0` paketini [dalloriam/apikit](https://github.com/dalloriam/apikit) deposuyla ilişkilendiriyordu. Bu kayıt ugur-murat-alt/ApiKit’in daha önce yayımladığı bir sürüm değildir. Projenin tarihsel 0.2 entegrasyon belgeleri de bu kayıtla karıştırılmamalı.

`apikit-rs`, `apikit-framework` ve `agz-apikit` adları için önceki sorguda paket kaydı bulunmadı. Bu bir rezervasyon veya yayın hakkı değildir. **Önceki öneri** paket adı olarak `apikit-rs` kullanılması ve Rust içe aktarma adının `apikit` olarak korunmasıydı. Henüz seçilmedi veya uygulanmadı.

Ad değişikliği yapılırsa [makronun paket çözümlemesi](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/crates/apikit-macros/src/lib.rs), yeniden adlandırılmış bağımlılık testi, CLI proje şablonları, örnek manifestleri, kilit dosyaları ve kurulum belgeleri birlikte doğrulanmalıdır. Dört kütüphane paketi `publish = false` ayarını devralıyor. Yerel `path` bağımlılıklarının yayımlanacak sürümleri de belirlenmelidir. [Cargo’nun yayımlanan bağımlılık kuralları](https://doc.rust-lang.org/cargo/reference/specifying-dependencies.html#multiple-locations) doğrultusunda gerçek paket içeriklerinin ve temiz tüketicinin sınanması gerekir.

### 15.3 R1–R8 kapsamında unutulmaması gerekenler

| Kayıt | Kapanış için gereken kanıt |
|---|---|
| R1 · Aday doğrulaması | Gerçek yayın commitinde platform, özellik, CLI, sözleşme, SDK, servis ve sürüm uyumluluğu sonuçları. Atlanan testlerin gerekçesi. |
| R2 · Üretim kimliği ve taşıma | Gerçek sağlayıcı, tenant ve nesne izinleri, dağıtım giriş noktası, TLS ve süregelen yetki yaşamı. |
| R3 · Kalıcı etkiler ve kurtarma | Süreç ölümüne ek olarak host kaybı, yüksek erişilebilirlik geçişi, alıcı kayıtlarıyla uzlaştırma ve sağlayıcı temizliği. |
| R4 · Uzun yük ve geri kazanım | Mevcut 600 saniyelik ayrı süreç denemesinin ötesinde bağımsız makine, temsili süre, aşırı yük ve sonrasındaki kaynak geri kazanımı. |
| R5 · Sözleşme evrimi | Rust API, makro, OpenAPI, protobuf, SDK, CLI raporu ve kalıcı veride kırıcı değişikliklerin açık değerlendirilmesi. |
| R6 · Dağıtım | Gerçek paketleme provası, bağımlılık çözümü, sürüm dosyaları, lisans bildirimleri, bağımsız derlemeler ve doğrulanmış imza veya köken kayıtları. |
| R7 · Ürün sahibi ve bakım | Ad, sürüm, destek kapsamı, bilinen riskler, bakım sorumluluğu ve yayın yetkisi. |
| R8 · Ürün ölçümleri | Sayısal hedeflerde karşılanan, kaçırılan ve doğrulanamayan sonuçların ayrı kaydı. Eksik yeteneklerin sessizce kapsamdan kaldırılmaması. |

Son kontrolde [CHANGELOG](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/CHANGELOG.md) en üstte #39–#41 entegrasyonunu gösteriyordu. #43–#52 kapsamını, API değişikliklerini ve geçiş talimatlarını tamamlamadan yayımlanmış ürün izlenimi vermemek gerekir.

Önceki değerlendirmede ilk geliştirici denemesi için `0.3.0-alpha.1`, daha geniş kabul için `0.3.0-beta.1` ve kalıcı destek sözleşmesi için ileride `1.0.0`. Bu sürümler henüz onaylanmadı. Ürün sahibinin hangi hedefleri hangi sürüm için zorunlu tuttuğu ayrıca kayda alınmalıdır. O zamana kadar hedefler ve açık kabul maddeleri geçerlidir.

### 15.4 19 Aralık durumu

- #52 birleşti; `main` = `a24a6f7`. Paketler hâlâ `publish = false`, sürüm etiketi yok, yayın yapılmadı.
- crates.io API'si `apikit` adını yine `dalloriam/apikit` (en yüksek sürüm `0.2.0`) ile ilişkilendiriyor. Paket adı kararı açık.
- `CHANGELOG.md` en üstte hâlâ #39–#41 bölümünü gösteriyor; #43–#52 kapsamı, API değişiklikleri ve geçiş talimatları eksik.

**Kaynaklar** · [Yayın politikası](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/docs/RELEASE-POLICY.md) · [Üretim hazırlığı](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/docs/PRODUCTION-READINESS.md) · [Kök manifest](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/Cargo.toml) · [Doğrulama geçmişi](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/VERIFICATION.md)
