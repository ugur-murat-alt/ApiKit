# Mimari, sorumluluk sınırları ve yaşam döngüsü

> Proje belleğinin bir parçası: [dizin ve güncel durum](README.md). İçerik 16 Aralık 2026 kaydıdır (inceleme ağacı `46cefa3`); sonraki tarihli eklemeler kendi tarihleriyle işaretlidir.

## 4. Mimari ve sorumluluk sınırları

### 4.1 Dört Rust paketi

| Paket | Sorumluluk | Tasarımın koruduğu sınır |
|---|---|---|
| `apikit-core` | Bağımlılık grafiği, kayıtlar, işlem bağlamı, durum, görev denetimi ve ortak tipler | HTTP protokolüne bağlı olmayan davranışı diğer taşımalarda kullanabilmek |
| `apikit` | Uygulama kurucusu, route ve HTTP davranışı, istek ve yanıt yönetimi, isteğe bağlı adaptörler | Tüketiciye tek giriş sunarken temel kütüphanelerin tiplerini ve kurallarını korumak |
| `apikit-cli` | Derlenmiş uygulamayı keşfetme, doğrulama, test, rapor, sözleşme ve istemci araçları | Uygulamanın gerçek kayıtlarını ve çalışma yollarını kullanmak |
| `apikit-macros` | Tekrarlanan tipli bildirimleri derleme sırasında üretme | Açık builder ile aynı anlamı korumak ve bağımlılığın yeniden adlandırılmasını desteklemek |

Rust çalışma alanında ayrıca `quickstart`, `renamed-macros` ve `external-plugins` bulunur. Sipariş, geliştirici verimliliği, kimlik ve benchmark projeleri ayrı manifestlerle sınandığı için kök çalışma alanının testi tek başına bütün örnekleri kapsamaz.

### 4.2 Neden Axum üzerine inşa edildi?

İsteklerin yönlendirilmesi, bağlantı, protokol ve asenkron çalışma için Axum, Tower, Hyper ve Tokio kullanılıyor. Serde veri temsillerini, SQLx sürücüleri ve bağlantıları, Tonic ve Prost gRPC ile protobuf ayrıntılarını taşıyor. APIKit’in katkısı aynı standartları her endpoint’te ayrı ayrı uygulama zorunluluğunu azaltmak.

Örneğin doğrudan Axum ile yazılmış sade bir handler’ın isteğe özel ek kuyruk, tenant kotası veya standart hata zarfı oluşturması gerekmeyebilir. APIKit bunları üstlendiği anda maliyet oluşur. Öte yandan ortak davranışı route kaydında çözüp birden fazla middleware’in yapacağı tekrarları kaldırabilir. Eşdeğer uygulama karşısındaki tahsis avantajının araştırılmaya değer olmasının nedeni budur. Bütün sistemi yönetmek kendiliğinden hız garantisi vermez.

### 4.3 Mimari değişse de korunacak ilkeler

- Kaynağın, görevin, bağlantının ve byte kapasitesinin bir sahibi olmalı. Hata, zaman aşımı ve çağıranın vazgeçmesi de ömür hesabına katılmalı.
- Erişim politikası açıkça seçilmeli. Kimlik doğrulama, rol veya izin kontrolü ile nesne sahipliği ayrı sorumluluklardır.
- Uygulama düzeyindeki sınır daha alt katmanlarda genişletilememeli. Bir işleme yeniden giriş, süreyi baştan başlatmamalı.
- Aynı gerçek birden çok kayıt listesine elle yazılmamalı. CLI, sözleşme, doğrulama ve istemci üretiminde ortak kaynağın sınırları açık kalmalı.
- İsteğe bağlı bir modülün kapalı olması, derlenip kullanılmaması ve aktif kullanılması ayrı ayrı ölçülmeli.
- Veritabanı işlemi, dış servise yapılmış bir çağrı ve yerel önbellek yazımı farklı sonuçlara sahiptir. Yan etkisi belirsiz bir işlem sessizce yeniden denenmemeli.
- Proje kendi ORM’sini, ikinci bir bağımlılık yönetimi sistemini, ayrı bir kimlik sunucusunu veya kontrolsüz bir arka plan çalışma zamanını kurmayı amaçlamıyor.

### 4.4 Ürünün kabul seviyeleri

**P0** temel altyapı, yaşam döngüsü ve doğrulama. **P1** entegrasyonlar ve gerçek işletim davranışı. **P2** gelişmiş isteğe bağlı yetenekler. **P3** kararlı sürüm ve bakım sözleşmeleri. Bir P2 modülünün çalışması P0 ve P1’deki kalan kanıt gereksinimlerini kapatmaz. E1–E5 ile Q1–Q2 ise aşamaları kesen çalışma alanlarıdır.

## 5. Bir isteğin ve kaynağın yaşamı

### 5.1 Bir API ayağa kalkarken

1. Uygulama kaynaklarını, bağımlılıklarını, varsayılan sınırlarını, route’larını ve isteğe bağlı politikalarını tanımlar.
2. `Api::check()`, kaynak başlatmadan görülebilecek sözleşme, politika ve bağımlılık hatalarını arar. Bir kaynağın tanımlı olması, sağlayıcıya gerçekten bağlanılabildiğini kanıtlamaz.
3. Bağımlılıklar yönlü çevrimsiz grafikte sıralanır. Bağımsız kaynaklar sınırlandırılmış gruplarla başlatılabilir. Başlangıç başarısızlığında daha önce açılmış olanlar geri alınır.
4. Kaynaklara ihtiyaç duyan kimlik, trafik ve diğer adaptörler bağlanır. Geç bağlama başarısız olursa temizliğin tamamlanması beklenir. Temizlik de başarısızsa ilk hata korunur.
5. Hazır uygulamanın router’ı trafiğe açılır. Görevler yalnızca tanımlanan sahiplik ve kapasite içinde başlatılır.

### 5.2 Bir HTTP isteği geldiğinde

Kavramsal akış şöyledir. Uygulama ve route için önceden hesaplanabilen ayarlar paylaşılır. Çalışma anında ilişkilendirme kimliği, kalan süre, iptal, kapasite ve gerekli yetki koşulları uygulanır. Girdi uygun biçimde okunur, handler çalışır ve çıktı sözleşmeye göre döner. Tam sıra, taşıma ve etkin politikalara bağlıdır.

Örneğin uygulama 5 saniye, profil 2 saniye ve endpoint 1 saniye sınırı koyuyorsa alt işlem kendi başına 5 saniyelik yeni bütçe açamaz. Varsayılan değer üst sınırdan miras alınır. Geçersiz genişletme yapılandırma aşamasında reddedilir. HTTP gövde limiti ve Tonic mesaj limiti ise ayrı kavramlardır.

Kritik ayrıntı, yanıt başlığının teslimiyle işin tamamlanması arasındaki farktır. Büyük bir dosya indirilirken handler yanıtı erken dönebilir. İstemci yavaşsa üretici çalışmayı sürdürür. Gerekli izinleri bu sırada serbest bırakmak kapasitenin olduğundan boş görünmesine yol açabilir. `ManagedBody` yanıtın sonuna, hataya veya bırakılmaya kadar gerekli yaşam döngüsünü taşır.

### 5.3 Bağlantı kesildiğinde veya uygulama kapanırken

Yeni kabul sınırlandırılır, çalışan işler için tanınmış süre kullanılır, gereken iptal işaretleri iletilir. Kaynak kullanan görevlerin kapanışı, kullandıkları kaynağın kapanmasından önce tamamlanmalıdır. İstemcinin bağlantıyı kesmesi işlem sonucunu gözlemlemesini engelleyebilir. Daha önce kalıcılaşmış bir veritabanı yazısı bu nedenle geri alınmış sayılamaz.

**Kaynaklar** · [Mimari](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/docs/ARCHITECTURE.md) · [Çekirdek yaşam döngüsü](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/docs/CORE-LIFECYCLE.md) · [Yapılandırma ve dayanıklılık](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/docs/CONFIGURATION-RESILIENCE.md)
