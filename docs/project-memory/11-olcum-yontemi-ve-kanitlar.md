# Ölçüm yöntemi, kanıtların korunması ve terimler

> Proje belleğinin bir parçası: [dizin ve güncel durum](README.md). İçerik 16 Aralık 2026 kaydıdır (inceleme ağacı `46cefa3`); sonraki tarihli eklemeler kendi tarihleriyle işaretlidir.

## 14. Ölçüm yöntemi ve kanıtların korunması

### 14.1 Karar vermek için yeterli ölçüm

1. **Soruyu sabitle.** APIKit önceki committen mi daha iyi, aynı davranışlı Axum’dan mı daha iyi, yoksa mutlak üretim bütçesini mi karşılıyor? Üçünün referansları farklıdır.
2. **Yükü eşleştir.** Yanıt gövdesi, hata biçimi, kuyruk, timeout, auth, tenant, boyut sınırı ve kalıcı yan etkilerden hangilerinin karşılaştırmaya girdiğini yaz.
3. **Kimliği sabitle.** Git SHA, çalışma ağacı, Cargo.lock, derleyici, etkin özellikler, derleme profili, mümkünse ikili dosya özeti ve ölçüm betiği aynı kayıtta bulunmalı.
4. **Sonuca kadar say.** Başlık döndü diye aktarımı başarılı sayma. Tam veri, beklenen durum, içerik veya özet, kapanış ve temizlik birlikte kontrol edilmeli.
5. **Zamanlama ve tanıyı ayır.** Normal release ile CPU, iş hacmi, P50 ve P99 ölçülür. DHAT tahsislerin nerede olduğunu, Callgrind talimat işini, Linux `smaps` sayfa dağılımını incelemeye yardım eder.
6. **Sıra etkisini azalt.** Kolları döndür, ısıtma ile ölçümü ayır, işlemci yerleşimini ve eşzamanlı yükü kaydet. Aynı makinede çekirdek ayırmak bağımsız yük üretici makinesinin yerini tamamen tutmaz.
7. **Belirsizliği koru.** Eşleştirilmiş yüzde değişimlerinin medyanı ile ayrı medyanların oranı aynı olmayabilir. Birçok #52 ölçümünde %95 bootstrap aralığı 10.000 yeniden örnekleme ve 52 başlangıç değeriyle hesaplandı.
8. **Geri dönüş koşulunu önceden belirle.** Hata, veri kaybı, sızıntı, eksik kapsam veya yanlış başarı sayımı varsa performans sonucu kabulün yerini alamaz.

**Aralık okuma örneği.** Hedef en az %5 fazla hacimse +%12,52 ve [+%6,08, +%29,01] aralığı o seri için yeterlidir. +%12 ve [−%3, +%30] aralığı yeterli değildir. Bir CPU düşüşünün sıfırdan kesin biçimde ayrılması da otomatik olarak %10 hedefinin karşılandığını göstermez.

DHAT’ta işlem başı yaklaşık maliyet için iki ayrı süreçte N ve 2N tamamlanmış işin toplam tahsis farkı N’e bölünür. Süreç başlatma ve kapanma giderleri küçük işlerde sonuca karışabilir. Saf WebSocket’te 309 ve 308 blok ölçüldüğünde negatif fark bir kazanç sayılmadı. Testin pozitif eğim kontrolü korundu ve daha büyük işlem sayısıyla yeniden ölçüldü.

### 14.2 Neden tek bir birleşimde üç yüz bin satır vardı?

Bu dosya için `git diff --numstat b95b3f4 048c72e` çıktısı uzantılara göre yeniden toplandı. #46 ile 827 dosyada 318.378 ekleme ve 350 silme görülüyor.

| Eklenen satırların dosya grubu | Satır |
|---|---:|
| `.rs` içindeki tüm eklemeler, test ve örnekler dâhil | 16.021 |
| JSON, JSONL, CSV, LOG ve TXT | 215.798 |
| HTML | 33.693 |
| Geri kalan uzantılar | 52.866 |
| **Toplam** | **318.378** |

Rust dosyalarındaki eklemeler toplamın yaklaşık %5’iydi. Uzantı hesabı bütün JSON dosyalarının gereksiz olduğunu söylemez. Büyük tekil dosyalar arasında Q1 ölçüm sonuçları, derleme zamanlama raporu ve entegrasyon girdileri bulunuyordu.

#50’nin ilk ara raporunda 715 dosyada +7.941 / −377.609 satır vardı. Son birleşmiş `029b440` için başlangıç `048c72e` ile karşılaştırma 719 dosyada +8.291 / −377.679 satırdır. Fark, ara rapordan sonraki committen kaynaklanır.

- 605 tarihsel dosya ve 17.412.302 bayt yeni kaynak ağacından çıkarıldı.
- Ayrı tarihsel arşiv 3.767.642 bayttı. Önceki raporda 605/605 hash ve iki farklı geri yükleme yolu doğrulandı.
- [Değişmez Git görünümü](https://github.com/ugur-murat-alt/ApiKit/tree/048c72eb772340e30ffacb13a93f8cd639ad15c4) ve [dosya envanteri](https://github.com/ugur-murat-alt/ApiKit/blob/46cefa30e2d14250fa3fa80535e341dc25c338ef/docs/evidence/historical-048c72e.json) sayesinde arşiv dosyası olmadan da özgün içerik bulunabilir.
- Mevcut dosya ağacı hafifledi. Git geçmişi yeniden yazılmadı. #39’un bulunamayan özgün yerel ham çıktısı gibi eskiden eksik kanıtlar bu işlemle geri kazanılmış sayılmaz.

Gelecek çalışmalar için önerim kaynakta kısa sonuç, yöntem, başarısız deneyler, sürüm kimliği ve geri yükleme tarifi tutmaktır. Ham ölçümler için bağımsız saklama, bütünlük doğrulaması ve kalıcı erişim planlanmalıdır.

### 14.3 Terim sözlüğü

| Terim | Bu projede karşılığı |
|---|---|
| ADR | Mimari kararın bağlamı, seçenekleri, kabul edilen yol ve sonuçları. Yazıldığı tarihin koşullarını yansıtır. |
| PR, HEAD ve SHA | Değişiklik önerisi, incelenen uç ve onu kesin tanımlayan Git özeti. PR açıklaması değişebilir. |
| CI | Kaynak üzerinde otomatik yürütülen doğrulamalar. Altı iş akışı içinde çok sayıda ayrı iş bulunur. |
| P50 ve P99 | İsteklerin sırasıyla %50 ve %99’unun tamamlandığı gecikme eşiği. |
| Throughput | Sürede tamamlanan yararlı iş. HTTP için istek/s, aktarımda MiB/s veya mesaj/s olabilir. |
| RSS | Sürecin fiziksel bellekte yerleşik sayfaları. Paylaşılan sayfaları da içerebilir. |
| Allocation | Bellek ayırma işlemi. Sayısı, toplam baytı ve aynı anda yaşayan miktarı farklı ölçülerdir. |
| Backpressure | Tüketici geride kaldığında üreticinin sınırsız veri biriktirmesini önleyen akış kontrolü. |
| EOF | Veri akışının sonu. Beklenen uzunluğa ulaşmak tek başına başarılı sonlanma kanıtı olmayabilir. |
| Fixture | Davranışı ve başlangıç koşulları belirlenmiş test uygulaması, veri veya servis düzeni. |
| Soak | Uzayan yük altında kaynak tüketimi ve yük kalktıktan sonra geri kazanımı gözleyen test. |
| MSRV | Projenin desteklediğini ilan ettiği en düşük Rust sürümü. |
