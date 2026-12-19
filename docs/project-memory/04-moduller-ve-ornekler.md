# Modüller, örnekler ve kapsam sınırları

> Proje belleğinin bir parçası: [dizin ve güncel durum](README.md). İçerik 16 Aralık 2026 kaydıdır (inceleme ağacı `46cefa3`); sonraki tarihli eklemeler kendi tarihleriyle işaretlidir.

## 6. Modüller, örnekler ve kapsam sınırları

Bu tablo bir modülün ilk çalışan biçimi ile üretim garantisini ayırt etmek için tutuldu. Opsiyonel özellikler seçilen Cargo özelliklerine ve uygulamanın yaptığı kayda bağlıdır.

| Alan | Yapılan iş | Sınır veya açık konu |
|---|---|---|
| HTTP ve REST | Route, tipli girdi, hata normalizasyonu, yanıt ve istek sınırları, sağlık uçları | Uygulama kendi iş kurallarını ve iş sonuçlarını doğrular. |
| Sözleşme ve SDK | OpenAPI, sözleşme anlık görüntüleri ve farkları, tipli sayfalama, Rust ve TypeScript istemci kabulü | Desteklenen şema alt kümesi ile yerel istemci gerektiren akışlar ayrı. |
| Yapılandırma | Tipli ayarlar, sır sağlayıcıları, açık zaman aşımı ve dayanıklılık kararları | Bir yazma işleminin yeniden denenebilirliğini iş anlamı belirler. |
| Kimlik ve izinler | Doğrulanmış kimlik bağlamı, politika, API anahtarı ve gerçek OIDC referansı | Kullanıcı doğrulanınca her nesneye erişim hakkı doğmaz. Açık akışta güncel hakların sürekli denetimi açık. |
| SQL ve önbellek | SQLx tabanlı PostgreSQL, MySQL ve SQLite yolları, Moka ve Redis uyumlu önbellekler | Migration, transaction sınırı, veri modeli ve tutarlılık stratejisi uygulamaya aittir. |
| Trafik yönetimi | Kota, idempotency, önbellek politikası ve istek kabulü | Kota aşımı, tekrar edilen istek ve belirsiz iş sonucu ayrı ele alınır. |
| Gözlemlenebilirlik | Sınırlı metrikler, ilişkilendirme, izleme, audit ve dış HTTP çağrısı yönetimi | Bir log satırı kalıcı iş kaydı yerine kullanılamaz. |
| WebSocket ve SSE | Uzun ömürlü bağlantı, kuyruk sınırları, JSON, ayrı binary ileti ve metin tabanlı SSE | Bağlantı ve mesaj bütçeleri farklıdır. Yavaş tüketicinin etkisi izlenmelidir. |
| gRPC | Unary, istemciden akış, sunucudan akış ve çift yönlü akış. Tonic ve protobuf sözleşmeleri | Yerel durum kodları, trailer ve mesaj limitleri korunur. Dağıtım koşulları ayrıca doğrulanır. |
| Jobs | Tipli iş kaydı, sınırlı kuyruk, gecikmeli ve dönemsel çalışma, sonuç ve görev denetimi | Süreç içi kuyruğun kalıcılığı varsayılamaz. |
| Olaylar ve webhook | Yerel yayın ve abonelik, tipli olay zarfı ve imzalı dış teslim | HTTP alındısı ile alıcının veritabanı işlemi farklı kanıtlardır. |
| Outbox | İş verisi ve olayın aynı PostgreSQL transaction’ında kaydı, süreli sahiplik ve teslim takibi | Tekrar teslim mümkündür. Alıcı yinelenen etkileri önlemelidir. |
| Nesne depolama | Sınırlı akışlar, tenant kapsamı, OpenDAL ile S3 uyumu ve yarım kalmış yükleme kontrolleri | Gerçek sağlayıcı izinleri, yaşa bağlı otomatik temizlik ve işletim garantileri ayrıca sınanır. |
| Eklentiler | Statik Rust kayıtları, manifest, bağımlılık ve yetenek denetimi, CLI görünürlüğü | Dinamik ikili eklenti yükleyicisi ve bağımsız görev yöneticisi yok. |

### 6.1 Hangi örnek hangi soruya cevap veriyor?

- [quickstart](https://github.com/ugur-murat-alt/ApiKit/tree/46cefa30e2d14250fa3fa80535e341dc25c338ef/examples/quickstart) küçük bir endpoint’ten CLI ve taşıma örneklerine kadar ilk çalışma noktasıdır.
- [orders-inventory](https://github.com/ugur-murat-alt/ApiKit/tree/46cefa30e2d14250fa3fa80535e341dc25c338ef/examples/orders-inventory) ortak iş mantığı, transaction, stok, idempotency, audit ve önbellek ilişkisini gösterir.
- [developer-productivity](https://github.com/ugur-murat-alt/ApiKit/tree/46cefa30e2d14250fa3fa80535e341dc25c338ef/examples/developer-productivity) uygulama altyapısını ve eşdeğer görevleri saymak için kullanılır.
- [identity-workflow](https://github.com/ugur-murat-alt/ApiKit/tree/46cefa30e2d14250fa3fa80535e341dc25c338ef/examples/identity-workflow) gerçek sağlayıcı, tarayıcı, oturum, tenant ve yetki ilişkisini sınar.
- [external-plugins](https://github.com/ugur-murat-alt/ApiKit/tree/46cefa30e2d14250fa3fa80535e341dc25c338ef/examples/external-plugins) eklentinin dış tüketici olarak çalışmasını, [renamed-macros](https://github.com/ugur-murat-alt/ApiKit/tree/46cefa30e2d14250fa3fa80535e341dc25c338ef/examples/renamed-macros) ise makroların yeniden adlandırılmış bağımlılıklarla çözülmesini sınar.

**Ürün kapsamının doğal sınırı** bir uygulamanın her problemini kütüphaneye taşımamaktır. Ortak altyapı, tekrar eden teknik yükü üstlenir. Örneğin aynı siparişin ikinci kez gönderilmesinin iş karşılığına, hangi verinin güncel kabul edileceğine ve hangi alıcı kaydının kesin kanıt sayılacağına uygulama karar verir.
