# رسائل haplak-view الخاصة.  كل مفتاح يبدأ بـ view-.

view-language-name = العربية

view-money-gbp = { $sign }{ $amount } £

view-error-title = خطأ
view-error-bad-request = تعذّر فهم الطلب.
view-error-forbidden = لا يمكنك الاطلاع على هذه الصفحة.
view-error-not-found = هذه الصفحة غير موجودة.
view-error-method = لا يمكن تنفيذ ذلك على هذه الصفحة.
view-error-too-large = هذا أكبر من أن يُرسَل.
view-error-too-many = طلبات كثيرة جدًا: يُرجى الانتظار قليلًا ثم المحاولة مجددًا.
view-rate-limited = طلبات كثيرة جدًا: حاول مجددًا بعد { $secs ->
    [zero] لحظة
    [one] ثانية واحدة
    [two] ثانيتين
    [few] { $secs } ثوانٍ
    [many] { $secs } ثانية
   *[other] { $secs } ثانية
}.
view-error-unavailable = هذا غير متاح الآن: يُرجى المحاولة بعد قليل.
view-error-server = حدث خطأ ما، وقد أُبلغ عنه.
view-error-other = تعذّرت خدمة الطلب.
# On an error page: which node drew it (its name, as the app's own footer gives it).
view-served-by = الخادم: { $node }

# Shown while a live page has lost its server and is trying to reach one again.
view-reconnecting = جارٍ إعادة الاتصال…
# Shown when a live page joins a node whose scripts or styles have changed since it was
# drawn, with a button to reload it.
view-updated = تم تحديث هذه الصفحة.
view-reload = إعادة التحميل
# Shown while a live page's server can't save changes, and no other server can take the page.
view-limited = لا يمكن حفظ التغييرات الآن.
# Shown while something clicked or sent has had no answer for a second.
view-waiting = ما زلنا نحاول…

view-upload-ready = جاهز
view-upload-progress = { $percent }٪
view-upload-storing = جارٍ الحفظ على العقد الأخرى
view-upload-stored = تم الحفظ
view-upload-io = تعذّر الحفظ ({ $why })
view-upload-failed = تعذّر الرفع ({ $why })
view-upload-too-many = عدد الملفات كبير جدًا: { $max } كحد أقصى
view-upload-too-large = الملف كبير جدًا: { $size } كحد أقصى
view-upload-not-accepted = نوع غير مقبول ({ $types })

view-size-bytes = { $n ->
    [zero] { $n } بايت
    [one] بايت واحد
    [two] بايتان
    [few] { $n } بايتات
   *[other] { $n } بايت
}
view-size-kb = { $n } ك.ب
view-size-mb = { $n } م.ب
view-load-failed = تعذّر تحميل هذا الجزء من الصفحة.
