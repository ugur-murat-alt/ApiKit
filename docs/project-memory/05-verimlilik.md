# Geliştirici ve ajan verimliliği

> Proje belleğinin bir parçası: [dizin ve güncel durum](README.md). İçerik 16 Aralık 2026 kaydıdır (inceleme ağacı `46cefa3`); sonraki tarihli eklemeler kendi tarihleriyle işaretlidir.

## 7. Geliştirici ve ajan verimliliği

### 7.1 Asıl ölçüm birimi tüketici uygulamasıdır

Karşılaştırmada ortak domain kodu iki tarafta aynı tutulur. Altyapı satırları, projeye özel bağlantı kodu, sözleşme kayıtları, hata çevirileri, politika, kaynak ve adaptör kurulumları gibi tekrarlanan işleri kapsar. Yazılan yapılandırma ayrıca hesaba katılır. Aynı işi Rust’tan YAML dosyasına taşımak kullanıcı maliyetini ortadan kaldırmaz.

**Kaynak azaltımı** = 100 × (Axum altyapı satırı − APIKit altyapı satırı) / Axum altyapı satırı.

| Aşama | Ölçülen profil | APIKit / Axum altyapı satırı | Azalma |
|---|---|---:|---:|
| #20 | Sipariş ve stok | 1.333 / 1.440 | %7,43 |
| #25 içindeki `d0d37ec` | Aynı referans ailesi | 1.198 / 1.440 | %16,81 |
| #38 | SQLite | 134 / 161 | %16,77 |
| #38 | Kurumsal API | 1.193 / 1.440 | %17,15 |
| #41 | SQLite | 118 / 161 | %26,71 |
| #41 | Kurumsal API | 1.149 / 1.440 | %20,21 |
| İlk E1 | Kimlik iş akışı | 2.678 / 2.584 | −%3,64, yani artış |
| #47–#50 | E1, ilk Axum kaynağı sabit | 2.026 / 2.584 | %21,59 |
| #47–#50 | E1, yapılandırma dâhil ve ilk referans sabit | 2.123 / 2.677 | %20,69 |

#20’de her iki tarafta aynı 628 satır iş kodu vardı. Toplam çalışma zamanı kaynağındaki azalma %5,17 idi. `d0d37ec` ile toplam azalma %11,70’e ulaştı. “Altyapı kodu %16,81 azaldı” ifadesi uygulamanın tamamına uygulanamaz.

#41’de yapılandırma dâhil sonuçlar SQLite için %20,18 ve kurumsal API için %20,26 oldu. İki profil de alt sınırı az farkla geçti. E1’de güncellenen Axum örneğinin satır sayısı da değişti. #50 entegrasyon kaydında güncel referans 2.660 satır ve azalma %23,83’tür. Proje kararında daha ihtiyatlı olan sabit 2.584 satırlık referansı kullanmak, Axum tarafının uzamasından doğabilecek yapay kazancı ayırır.

### 7.2 Hangi değişiklikler geliştiriciye yardım etti?

- `Infrastructure` ve `ResourceKey<T>` ile kaynak adları, tipler ve ortak bağlantı kodları merkezileştirildi.
- `RoutePolicy`, `routes_with_policy!` ve `register_with_policy` ile benzer endpoint’lerdeki tekrarlar azaltıldı. Açık builder yolu korundu.
- `AppState::require`, tipli işlem ve önbellek hatalarıyla birlikte, kaynağa erişme ve hatayı doğru katmana taşıma işini sadeleştirdi.
- İstek başlıkları ve şemalar için tipli bildirimler, OpenAPI ile gerçek davranış arasındaki farkı azalttı.
- `discover --section` ile ajan, bütün kütüphaneyi taramadan ilgili endpoint, kaynak, politika ve testleri görebilir. Seçili çıktı kısmi envanterdir. Bir alanın orada görünmemesi onun desteklenmediğini göstermez.

### 7.3 Satır sayısının gizlediği sonuç

E1’de altı bağımsız gözlemsel oturumun tamamı dokuz kontrol içeren bakım görevini geçti. Medyan kabul süresi Axum’da 269,611 saniye, APIKit’te 330,252 saniyeydi. Eşleştirilmiş süre azaltımının medyanı **−%27,79** oldu. Bu deneyde APIKit daha yavaştı. İki ayrı grubun medyanlarını bölerek aynı eşleştirilmiş sonucu bulmak gerekmez.

Bu küçük çalışma eski bağımlılık düzenine aittir. Bir APIKit denemesinde ilk zorunlu kontrol başarısız oldu, ikinci denemede geçti. Tam token, araç çağrısı, yapılandırma ve düzeltme maliyetleri kaydedilemedi. Bunların değeri **bilinmiyor**. Sıfır yazılması veya insan performansına genellenmesi yanıltıcı olur.

| Kullanıcı maliyeti | Asgari azalma | İleri hedef | Kanıt durumu |
|---|---:|---:|---|
| Tekrarlanan altyapı kodu | %20 | %40 | Seçili profillerde asgari hedef karşılandı. |
| Uçtan uca geliştirme süresi | %30 | %50 | Doğrulanmadı. |
| Ajan token tüketimi | %25 | %50 | Tam sağlayıcı kaydı yok. |
| Araç çağrısı | %25 | %50 | Eşdeğer görevlerde yeterli kayıt yok. |
| Hata düzeltme döngüsü | %30 | %50 | İlk başarısız denemeleri de kapsayacak ölçüm gerekli. |
| Yapılandırma işlemi | %30 | %60 | Satır sayısından ayrı ölçülmeli. |

**Ders.** Yeni bir yardımcı API, okunacak kavramları ve hata düzeltme süresini artırabilir. Bir sonraki verimlilik deneyinde ilk keşiften çalışan değişikliğe kadar geçen süre, başarısız girişimler ve doğrulama maliyeti birlikte kaydedilmeli.

**Kaynaklar** · [Sipariş ölçümü](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/docs/REFERENCE-API.md) · [Verimlilik yöntemi](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/docs/DEVELOPER-PRODUCTIVITY.md) · [ADR 0033](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/docs/adr/0033-consumer-cost-and-productivity-experiments.md) · [E1 çalışma günlüğü](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/docs/E1-IDENTITY-EXECUTION.md)
