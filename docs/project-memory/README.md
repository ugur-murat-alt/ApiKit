# APIKit proje belleği

**9–19 Aralık 2026 · İlk fikirden PR #52'nin birleşmesine**

> APIKit’in ilk sorusu şuydu. Bir geliştirici yeni bir API yazdığında neden istek yönetimini, erişim kurallarını, hata biçimini, test düzenini ve dokümantasyon bağlantılarını tekrar kuruyor? Projenin amacı, geliştiricinin iş kuralına odaklanabilmesi ve aynı işin bir kodlama ajanı tarafından da güvenilir biçimde tamamlanabilmesi.

Bu klasör, projenin kararlarını, ölçümlerini, başarısız denemelerini ve açık işlerini konulara bölünmüş hâlde tutar. Ana içerik 16 Aralık 2026 tarihli durum kaydıdır; depo bağlantılarının çoğu o günkü sabit inceleme ağacına (`46cefa30e2d14250fa3fa80535e341dc25c338ef`) gider. Sonraki tarihli eklemeler kendi tarihleriyle işaretlidir.

Sonraki oturumlarda önce aşağıdaki sürüm kimliklerini kontrol et. Daha yeni bir dal, karar veya ölçüm varsa yeni tarihi ekle ve eski sonucu kendi koşullarıyla koru. Bağlantılar açılmasa da ana kararlar, sayılar, gerekçeler ve açık konular bu dosyalardan okunabilir.

## Güncel durum (19 Aralık 2026)

| Kayıt | Doğrulanan durum |
|---|---|
| Proje | [ugur-murat-alt/ApiKit](https://github.com/ugur-murat-alt/ApiKit) · Rust · MIT OR Apache-2.0 · herkese açık |
| İlk Git kaydı | `be21686bed25dd8f0789d61ac8820a19632c25b9` · 9 Aralık |
| Son birleşmiş sürüm | `main` · `a24a6f79b024075ecf145e25a63aaea5a885d73a` · [PR #52](https://github.com/ugur-murat-alt/ApiKit/pull/52) birleşmesi · 17 Aralık |
| Açık PR | Yok (19 Aralık, `gh pr list`) |
| `main` üzerindeki CI | `a24a6f7` için Rust CI, Contract and SDK, Security and compatibility, Orders reference API ve Performance and allocation baseline iş akışları başarılı |
| Paket durumu | Manifest `0.3.0`, proje olgunluğu pre-alpha. En düşük desteklenen Rust sürümü 1.95.0. Bütün paketler `publish = false`. Sürüm etiketi yok. |
| Yayın kararı | Beklemede. Paket yayımlanmadı. crates.io'daki `apikit` adı başka bir projeye ait (19 Aralık'ta yeniden doğrulandı). |
| Değişiklik günlüğü | `CHANGELOG.md` en üstte hâlâ #39–#41 bölümünü gösteriyor; #43–#52 girdileri eksik. |

### 16 Aralık kaydının sürüm tablosu

| Kayıt | O günkü durum |
|---|---|
| Son birleşmiş sürüm | `main` · `1e8b206d8b2e52e7071ec24367d2d4fcd1a5a313` · PR #51 |
| İncelenen geliştirme dalı | `perf/e2-transfer-ownership` · PR #52 · açık, taslak |
| Son incelenen commit | `46cefa30e2d14250fa3fa80535e341dc25c338ef` · 16 Aralık |
| Kapsam | `main` geçmişinde 181, #52 ucundan erişilen geçmişte 190 commit (birleştirme commitleri dâhil). #52’nin `main` farkı 61 dosya, +4.603 / −812 satır. |
| CI | #52’nin altı iş akışı geçti. |

## Bir dakikada projenin özü

APIKit, Rust ile API geliştiren insanların ve ajanların tekrar eden altyapı işlerini azaltmak için Axum ve Tokio üzerine kurulmuş modüler bir kütüphane ailesidir. Temel fikir, uygulamanın çalışma anındaki davranışıyla CLI’nin, testlerin, OpenAPI çıktısının ve istemcilerin aynı kayıtları kullanmasıdır.

**En öğretici örnek sipariş oluşturmaktır.** Bir siparişin kabul edilebilir olup olmadığını, stok düşümünü ve işlemin hangi verilerle birlikte kalıcılaşacağını uygulama belirler. APIKit ise kimliğin nereden geleceğini, istek bütçesini, gerekli başlıkların sözleşmesini, hata yanıtını ve test çalıştırma biçimini ortaklaştırır. Sipariş iki kez gönderildiğinde stok yalnızca bir kez azalmalı. Test, HTTP 201 almanın yanında bu gerçek etkiyi de kontrol etmelidir.

**En güçlü kanıtlar** dört alanda toplandı.

- Belirli SQLite, kurumsal API ve kimlik profillerinde uygulamanın tekrarlanan altyapı kodu en az %20 azaldı. İlk gerçek sipariş örneğinde sonuç yalnızca %7–8 düzeyindeydi.
- #52’deki GitHub ölçümlerinde beş public HTTP senaryosunda eşdeğer Axum’a göre istek başına CPU %2,39–8,34 daha düşüktü. Yerel plaintext, JSON ve echo testlerinde tahsis sayısı %33,43–50,00 azaldı.
- 64 KiB yüklemede veriyi işlem sırasında tüketen yeni yol, önceki sahiplik gerektiren APIKit yoluna kıyasla tahsis edilen baytı yaklaşık %95,72 azalttı. Veriyi sonradan kullanacak tüketicide aynı tasarruf varsayılamaz.
- İlk istekten önce bile APIKit’in kendi çalıştırılabilir kod sayfalarında 536 KiB fark ölçüldü. Bellek sorununun önemli bölümü uygulama başlarken oluşuyor.

**En büyük belirsizlikler** kullanıcıların işi ne kadar sürede bitirdiği, aynı davranışla bellekte Axum seviyesine ulaşılması, bütün aktarım türlerinin performansı ve gerçek dağıtım ortamında arızadan toparlanmadır. Adil bir karşılaştırma için uygulamanın sağladığı davranış, kullanılan kaynaklar ve tamamlanan iş aynı olmalıdır.

## Parçalar

| Dosya | Ne anlatır |
|---|---|
| [01 · Amaç ve hedefler](01-amac-ve-hedefler.md) | İlk kullanıcı beklentisi, hedeflerin neden değiştiği, kalıcı kararlar ile oturuma özgü talimatlar |
| [02 · Tarihçe](02-tarihce.md) | Git ve PR kronolojisi, entegrasyonlarda değişen düşünce |
| [03 · Mimari ve yaşam döngüsü](03-mimari-ve-yasam-dongusu.md) | Dört paket, Axum seçimi, korunacak ilkeler, kabul seviyeleri, isteğin ve kaynağın yaşamı |
| [04 · Modüller ve örnekler](04-moduller-ve-ornekler.md) | Her modülün yaptığı iş ve sınırı, hangi örneğin hangi soruya cevap verdiği |
| [05 · Verimlilik](05-verimlilik.md) | Tüketici uygulamasında kod azaltımı, ajan ve kullanıcı maliyeti hedefleri |
| [06 · E1 kimlik](06-e1-kimlik.md) | Gerçek Keycloak/OIDC uygulaması, ilk başarısızlık ve RSS düzeltmeleri |
| [07 · E2 byte aktarımı](07-e2-byte-aktarimi.md) | Yükleme, indirme, binary WebSocket, maliyetin adım adım ayrılması |
| [08 · Q1 performans ve Axum](08-q1-performans-ve-axum.md) | RSS ve tahsis deneyleri, Axum referans türleri, #52 son karşılaştırma tabloları |
| [09 · Q2 güvenilirlik ve Outbox](09-q2-guvenilirlik-ve-outbox.md) | Arıza kanıtları, Outbox gerekçesi ve hızı, CI hatalarından dersler |
| [10 · Elenen denemeler](10-elenen-denemeler.md) | PGO, opt-level, bağlayıcı sıralaması ve ilk sonuca bakmanın riski |
| [11 · Ölçüm yöntemi ve kanıtlar](11-olcum-yontemi-ve-kanitlar.md) | Karar için yeterli ölçüm, büyük diff'in nedeni, kanıt arşivi, terim sözlüğü |
| [12 · Yayın ve paket adı](12-yayin-ve-paket-adi.md) | Yayın kararı, crates.io ad çakışması, R1–R8 engelleri |
| [13 · Açık işler](13-acik-isler.md) | Öncelikli deneyler, yol haritası alanları, yeniden yazım kararı |
| [14 · Devralma rehberi](14-devralma-rehberi.md) | İlk on dakika, kontrol komutları, oturum özeti, kodu nereden okumalı, güncelleme şablonu |
| [15 · ADR dizini](15-adr-dizini.md) | 35 mimari kararın konusu ve yeniden bakma durumu, belleğin kanıt sınırları |
| [16 · agz-code ile kullanım](16-agz-code-ile-kullanim.md) | 19 Aralık değerlendirmesi: APIKit agz-code içinde nerede kullanılır, nerede kullanılmaz |

## Bu klasör nasıl güncellenir?

- Yeni bir çalışma, ilgili parçaya [devralma rehberindeki şablonla](14-devralma-rehberi.md#175-bundan-sonra-bu-dosya-nasıl-güncellenmeli) tarihli bir alt başlık olarak eklenir. Yeni kanıt eski bir sonucu değiştiriyorsa eski satır silinmez; hangi koşulun değiştiği yazılır.
- Yukarıdaki "Güncel durum" tablosu her birleşmeden sonra yenilenir.
- Ham ölçüm dosyaları bu klasöre konmaz; kısa sonuç, yöntem, sürüm kimliği ve geri yükleme tarifi yazılır.

**Hatırlanacak ana fikir.** Bir endpoint’i daha az kodla yazabildiğimizde ilk faydayı görürüz. Bir başkası o endpoint’i doğru anlayıp zamanında değiştirebildiğinde, hata altında sistem güvenilir kaldığında ve aynı davranışı daha az kaynakla sunabildiğimizde ürünün asıl değerini ölçmüş oluruz.
