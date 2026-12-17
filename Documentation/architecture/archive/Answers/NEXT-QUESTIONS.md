# NEXT-QUESTIONS — پرسش‌های مرحله‌ی بعد طراحی Ferrum

- **نسخه:** 1.0-draft
- **هدف:** تبدیل معماری سطح بالا به قراردادهای قابل پیاده‌سازی، بدون شروع زودهنگام Implementation.
- **مبنای تصمیم:** ADR-01 تا ADR-28 پذیرفته‌شده.
- **رابطه با OPEN-QUESTIONS:** این سند پرسش‌های عمیق‌تر و مرحله‌ی بعدی را تعریف می‌کند؛ موارد باز بنیادی در OPEN-QUESTIONS باقی می‌مانند.

## روش پاسخ‌گویی

برای هر سؤال ثبت شود:
- وضعیت: Proposed / Needs Technical Review / Experiment / Deferred.
- مسئولیت Subsystem.
- Invariants و Authority checks.
- Normal path و Failure path.
- Resource lifetime و Quiescence.
- Error/result semantics.
- آزمون Unit، Property، Integration یا Fault Injection.
- اثر احتمالی بر ABI و ADR.

---

# NQ-01 — Kernel Object/Handle/Capability Contracts

### NQ-01.1 — Handle Table Ownership
- Handle Table دقیقاً متعلق به Execution Domain است یا در یک Process container نگهداری می‌شود؟
- آیا Domain می‌تواند چند Table داشته باشد؟
- Table lifetime با Domain Closing چه رابطه‌ای دارد؟

### NQ-01.2 — Handle Lookup Atomicity
- Lookup و Close هم‌زمان چه نتیجه‌ای دارند؟
- آیا عملیات پس از Lookup یک Reference/Pinned Operation Token می‌گیرد؟
- چگونه از ABA و reuse در زمان عملیات جلوگیری می‌شود؟

### NQ-01.3 — Capability Validation Point
- اعتبار Capability فقط هنگام ورود Syscall بررسی می‌شود یا در نقطه‌ی مصرف حساس نیز لازم است؟
- اگر عملیات چند مرحله دارد، کدام مرحله authority را تثبیت می‌کند؟
- چه زمانی لازم است Capability دوباره بررسی شود؟

### NQ-01.4 — Rights Taxonomy
- Rights عمومی مثل READ/WRITE/CONTROL/TRANSFER مفیدند یا هر Resource Type مجموعه‌ی خاص خود را دارد؟
- آیا Rights bitmask مشترک به معنای Universal Resource Object می‌شود؟
- چگونه حق Control از حق Use جدا می‌شود؟

### NQ-01.5 — Capability Transfer
- انتقال Capability به Channel چه زمانی Commit می‌شود؟
- اگر Queue پر یا Peer بسته باشد، Capability در فرستنده باقی می‌ماند؟
- آیا انتقال Move است، Copy/Derive است یا هر دو در قالب عملیات جدا؟

### NQ-01.6 — Capability Escrow
- آیا Resource می‌تواند هنگام عملیات موقتاً در Escrow باشد؟
- چه کسی در زمان Escrow مالک Lifecycle می‌ماند؟
- Failure قبل و بعد از Commit چه نتیجه‌ای دارد؟

### NQ-01.7 — Capability Audit
- Audit event شامل چه حداقل داده‌ای است؟
- آیا Resource Identity یا User Data ممکن است حساس باشد؟
- چگونه Audit rate-limit و tamper-resistance می‌شود؟

### NQ-01.8 — Cross-Domain Authorization
- چگونه Receiver اختیار Resource دریافتی را اعتبارسنجی می‌کند؟
- آیا Capability همیشه با یک Transfer Token به Handle محلی تبدیل می‌شود؟
- آیا Authority از Sender به Receiver منتقل می‌شود یا Delegated می‌شود؟

---

# NQ-02 — Process, Domain and Thread Contracts

### NQ-02.1 — Process Identity and Instance Generation
- Process ID چه Scope و Generation دارد؟
- آیا Process Identity پس از Exit قابل reuse است؟
- Debugger/Service Supervisor چگونه Instance جدید را از قبلی جدا می‌کند؟

### NQ-02.2 — Process Creation Transaction
- مراحل Allocate, Initialize, Load, Validate, Attach Domain, Create Thread و Publish چیست؟
- نقطه‌ی Commit کجاست؟
- چه منابعی در Failure Rollback می‌شوند و کدام‌ها ممکن است Quarantine شوند؟

### NQ-02.3 — Thread Startup
- Thread چه زمانی قابل Schedule شدن است؟
- Stack، TLS، Register Context و Capability Domain چه زمانی معتبر می‌شوند؟
- آیا Thread قبل از Ready شدن Process قابل اجراست؟

### NQ-02.4 — Thread Exit
- Thread Exit چه Cleanupهایی را خودش انجام می‌دهد؟
- چه منابعی توسط Thread Manager و چه مواردی توسط Owner Resource پاک می‌شوند؟
- چگونه Thread Join با Thread Object lifetime جدا می‌شود؟

### NQ-02.5 — Process Exit and Orphaned Resources
- چه Resourceهایی به Process وابسته‌اند و چه Resourceهایی مستقل‌اند؟
- آیا Process Exit به‌صورت synchronous یا asynchronous گزارش می‌شود؟
- وضعیت Cleanup ناقص چگونه به Supervisor گزارش می‌شود؟

### NQ-02.6 — Domain Closing
- آیا Domain ابتدا admission را می‌بندد و بعد In-flight operationها را Drain می‌کند؟
- Capabilityهای مشتق‌شده چه زمانی بی‌اعتبار می‌شوند؟
- اگر Resourceهای delegated هنوز فعال‌اند چه رخ می‌دهد؟

### NQ-02.7 — Thread Blocking and Wakeup
- Wait Queue متعلق به کدام Subsystem است؟
- Wakeup هم‌زمان با Timeout یا Cancellation چگونه حل می‌شود؟
- چگونه از lost wakeup جلوگیری می‌شود؟

### NQ-02.8 — Kernel Worker Model
- Kernel Workerها Domain/Capability model جدا دارند؟
- آیا Kernel Thread می‌تواند به Resourceهای User دسترسی داشته باشد و با چه Tokenی؟
- چگونه privilege leakage بین Kernel Workerها جلوگیری می‌شود؟

---

# NQ-03 — Memory Manager and Virtual Memory

### NQ-03.1 — Physical Frame Ownership
- Frame allocation مالکیت را به چه موجودیتی می‌دهد؟
- آیا Allocator مالک Resource است یا صرفاً مدیریت free list را انجام می‌دهد؟
- Frame transfer چگونه ثبت می‌شود؟

### NQ-03.2 — Address Space Construction
- Address Space از چه مرحله‌ای معتبر است؟
- Kernel mappingها چگونه مشترک یا مستقل‌اند؟
- User range و Kernel range چه Invariantهایی دارند؟

### NQ-03.3 — Mapping Object Contract
- Mapping یک Resource مستقل است یا رکوردی متعلق به Address Space؟
- Mapping removal چگونه با Frame lifetime هماهنگ می‌شود؟
- چند Mapping از یک Frame چه شمارنده/Reference semantics دارند؟

### NQ-03.4 — Page Fault Classification
- Not-present، protection fault، COW، stack growth و invalid access چگونه تفکیک می‌شوند؟
- کدام Fault قابل Resolve است و کدام Process را Terminate می‌کند؟
- Fault handler در چه Contextی اجرا می‌شود؟

### NQ-03.5 — Copy-on-Write
- COW برای Process creation، Shared Memory و File Mapping لازم است؟
- Copy race و refcount transition چگونه حل می‌شوند؟
- COW fault در فشار حافظه چه نتیجه‌ای دارد؟

### NQ-03.6 — Memory Pressure
- Low-memory threshold چگونه تعیین می‌شود؟
- کدام Allocationها reserve اضطراری دارند؟
- آیا Kernel می‌تواند User Service را برای reclaim درخواست کند؟
- اگر Userspace policy service پاسخ ندهد چه می‌شود؟

### NQ-03.7 — Kernel Heap and Allocation Failure
- کدام مسیرها باید fallible allocation داشته باشند؟
- کدام مسیرهای Interrupt/Boot حق تخصیص ندارند؟
- آیا allocator recursion و emergency reserve نیاز است؟

### NQ-03.8 — Guard Pages and Stack Growth
- Kernel/User stack چه guard و maximum size دارد؟
- Stack growth خودکار است یا صریح؟
- Overflow و recursion exhaustion چگونه مهار می‌شود؟

### NQ-03.9 — Memory Mapping API
- Map/Unmap/Protect/Share چه عملیات‌های مجزا هستند؟
- آیا Permission transition نیازمند quiescence است؟
- چه کسی mapping metadata را مالک است؟

### NQ-03.10 — Memory Reclamation
- کدام referenceها باید صفر شوند؟
- TLB invalidation و IOMMU invalidation چه وابستگی دارند؟
- آیا Reclaim چندمرحله‌ای و asynchronous است؟

---

# NQ-04 — IPC and Synchronization

### NQ-04.1 — Channel Topology
- Channel point-to-point است یا multi-peer؟
- Endpointها یک‌به‌یک‌اند یا هر سمت چند Client دارد؟
- آیا Control/Data channel جدا لازم است؟

### NQ-04.2 — Message Framing
- Message length، alignment، version و maximum size چیست؟
- آیا scatter/gather پشتیبانی می‌شود؟
- چگونه malformed message بدون Crash سرویس رد می‌شود؟

### NQ-04.3 — Shared Memory Transfer
- چه زمانی برای payload بزرگ Shared Memory از Copy بهتر است؟
- Ownership و permission بعد از transfer چیست؟
- چه کسی مسئول Unmap و Reclaim است؟

### NQ-04.4 — Notification Semantics
- Notification level-triggered است یا edge-triggered؟
- آیا coalescing مجاز است؟
- چگونه از lost notification جلوگیری می‌شود؟

### NQ-04.5 — Wait and Timeout
- Timeout بر اساس Monotonic Clock است؟
- Cancel و Wakeup race چگونه resolve می‌شود؟
- آیا Wait قابل interruption است؟

### NQ-04.6 — Deadlock Avoidance
- آیا IPC synchronous call مجاز است؟
- چه قواعدی برای callback/reentrancy لازم است؟
- آیا dependency graph یا timeout policy کفایت می‌کند؟

### NQ-04.7 — Backpressure Fairness
- Queue limit per Channel، Sender یا Domain است؟
- آیا یک Sender می‌تواند ظرفیت سایرین را مصرف کند؟
- Fair scheduling پیام‌ها چگونه انجام می‌شود؟

### NQ-04.8 — Peer Failure
- Peer crash چه اثری بر queued/in-flight messageها دارد؟
- Client چگونه PeerLost را از Timeout تشخیص می‌دهد؟
- چه metadataای برای reconnect لازم است؟

---

# NQ-05 — I/O and Driver Framework

### NQ-05.1 — I/O Request Ownership
- Request را Client، I/O Manager یا Device Subsystem مالک است؟
- Request ownership در Accept/Submit چه زمانی منتقل می‌شود؟
- آیا Request بعد از Client exit می‌تواند باقی بماند؟

### NQ-05.2 — Completion Delivery
- Completion به Queue، Event، Callback یا Waitable Object تحویل می‌شود؟
- اگر گیرنده Crash کند، Completion کجا باقی می‌ماند؟
- آیا completion port abstraction لازم است؟

### NQ-05.3 — Cancellation Contract by Device Class
- Storage، Network، USB و GPU هرکدام چه Cancel guarantee دارند؟
- کدام عملیات Cancelable نیستند؟
- Partial completion چطور گزارش می‌شود؟

### NQ-05.4 — Driver Isolation
- Driver process چه منابعی می‌گیرد؟
- Interrupt delivery و DMA authority چطور محدود می‌شوند؟
- Device reset permission از کجا می‌آید؟

### NQ-05.5 — Driver Versioning
- Driver Contract چگونه versioned می‌شود؟
- آیا backward compatibility برای Device Subsystem لازم است؟
- Capability negotiation در زمان bind چگونه انجام می‌شود؟

### NQ-05.6 — Hotplug and Removal
- Removal event چه زمانی قطعی است؟
- Clientهای فعال چگونه notified می‌شوند؟
- Device instance generation و stale handle چگونه کنترل می‌شود؟

### NQ-05.7 — Driver Crash Recovery
- چه Driverهایی restartable هستند؟
- State restoration را Driver انجام می‌دهد یا Device Subsystem؟
- چه زمانی Reset سخت‌افزار ضروری/ممنوع است؟

---

# NQ-06 — Boot, Platform and Interrupts

### NQ-06.1 — Boot Memory Handoff
- Bootloader memory بعد از چه زمانی قابل reclaim است؟
- کدام ساختارها باید کپی شوند؟
- Kernel image/stack/boot info چه زمانی immutable می‌شوند؟

### NQ-06.2 — CPU Feature Policy
- Required، optional و forbidden CPU features کدام‌اند؟
- Feature negotiation در چند CPU آینده چگونه می‌شود؟
- Boot روی CPU ناقص چه نتیجه‌ای دارد؟

### NQ-06.3 — Platform Discovery
- ACPI Table parsing در Kernel یا Userspace است؟
- کدام بخش‌های ACPI نیازمند دسترسی privileged هستند؟
- چگونه Parser آسیب‌پذیر از Kernel TCB خارج می‌شود؟

### NQ-06.4 — Interrupt Routing
- Vector allocation چه مالکیتی دارد؟
- Interrupt affinity و sharing policy چیست؟
- چگونه interrupt storm مهار می‌شود؟

### NQ-06.5 — Timer and Timekeeping
- Scheduler timer با high-resolution timer چه رابطه‌ای دارد؟
- Clocksource failover چگونه انجام می‌شود؟
- Sleep/wakeup و wall clock چه semantics دارند؟

### NQ-06.6 — Early Console
- Early logging از کدام device/transport استفاده می‌کند؟
- آیا log path در panic/interrupt امن است؟
- چه زمانی به Console Service منتقل می‌شود؟

---

# NQ-07 — Storage, Network and Desktop Services

### NQ-07.1 — Storage Stack Boundary
- Block Request، Volume، Partition و Filesystem کدام Serviceها را دارند؟
- Cache policy کجا قرار می‌گیرد؟
- Flush/Barrier semantics چگونه end-to-end حفظ می‌شود؟

### NQ-07.2 — Filesystem First Slice
- اولین filesystem read-only باشد یا writable محدود؟
- چه عملیات‌های file لازم‌اند؟
- Crash consistency معیار پذیرش چیست؟

### NQ-07.3 — Network Buffer Ownership
- Packet Buffer در Driver، Network Service یا Socket Client متعلق به کدام است؟
- Zero-copy transfer چگونه lifetime را مدیریت می‌کند؟
- DMA و shared buffer چه محدودیت‌هایی دارند؟

### NQ-07.4 — Network Isolation
- Socket/Endpoint به Domain چگونه اعطا می‌شود؟
- Network policy و per-app permission کجا enforce می‌شود؟
- DNS و name resolution در کدام سرویس است؟

### NQ-07.5 — Display and Compositor
- Display ownership و modeset authority چیست؟
- Surface Buffer grant و revoke چگونه انجام می‌شود؟
- Secure desktop/credential surface چگونه از App جدا می‌شود؟

### NQ-07.6 — GPU Execution
- Command submission validation کجا انجام می‌شود؟
- GPU context و memory residency چه lifecycle دارند؟
- GPU hang/reset چه اثری بر Clientها دارد؟

### NQ-07.7 — Audio Graph
- Audio Engine چه Clock و Scheduling modelی دارد؟
- Clientها چه Buffer/Device capability می‌گیرند؟
- Latency و underrun چه معیارهایی دارند؟

### NQ-07.8 — Input Routing
- Keyboard/Pointer focus چه کسی تعیین می‌کند؟
- Global hotkey و secure attention sequence چگونه محافظت می‌شود؟
- Input injection و remote input چه سطح اعتمادی دارند؟

---

# NQ-08 — Supervisor, Identity and Application Model

### NQ-08.1 — Boot Service Graph
- Boot-critical serviceها چگونه تعریف می‌شوند؟
- Service startup dependency cycle چگونه مدیریت می‌شود؟
- Degraded boot چه حالت‌هایی دارد؟

### NQ-08.2 — Service Restart
- Restart backoff و crash-loop policy چیست؟
- Service identity در restart ثابت است یا instance جدید؟
- Client reconnection چه وقت safe است؟

### NQ-08.3 — User and Session Identity
- User identity از credential تا Execution Domain چگونه جریان دارد؟
- Session boundary چیست؟
- Logout و fast-user-switching چه اثری دارند؟

### NQ-08.4 — Application Manifest
- Manifest چه اطلاعاتی درباره‌ی executable، dependency، capability request و version دارد؟
- Manifest signed است؟
- Unknown permission چگونه رفتار می‌شود؟

### NQ-08.5 — Capability Grant UX
- کاربر چگونه grant حساس را تأیید/رد می‌کند؟
- Grant دائمی، session-only یا one-shot داریم؟
- Revocation از UI چگونه به Kernel/Service می‌رسد؟

### NQ-08.6 — Package Update
- Atomic update برای Appها چگونه انجام می‌شود؟
- Running process روی نسخه‌ی قدیمی می‌ماند یا restart می‌شود؟
- Rollback data compatibility چگونه تضمین می‌شود؟

---

# NQ-09 — ABI, Runtime and Compatibility

### NQ-09.1 — ABI Layering
- Kernel ABI، Execution ABI، IPC Protocol و Runtime API دقیقاً کجا جدا می‌شوند؟
- چه قراردادهایی داخلی‌اند؟
- چگونه version negotiation انجام می‌شود؟

### NQ-09.2 — Syscall Calling Convention
- Register assignment، argument count، return convention و error convention چیست؟
- Struct versioning و size fields چگونه طراحی می‌شوند؟
- Unknown flags چه نتیجه‌ای دارند؟

### NQ-09.3 — Userspace Runtime
- Runtime مسئول startup، TLS، allocator، thread bootstrap و syscall wrappers چیست؟
- آیا چند Runtime می‌توانند روی یک Kernel ABI باشند؟
- چه چیزی به POSIX compatibility layer تعلق دارد؟

### NQ-09.4 — Dynamic Linking
- آیا dynamic linker در First GA لازم است؟
- Relocation و library identity چگونه امن می‌شوند؟
- Library update با process lifetime چه رابطه‌ای دارد؟

### NQ-09.5 — Compatibility Promise
- کدام ABIها برای Third-party developers تضمین می‌شوند؟
- Deprecation period چقدر است؟
- آیا compatibility layer versioned مستقل دارد؟

---

# NQ-10 — Security, Recovery and Product Quality

### NQ-10.1 — Threat Model Review
- Attacker capability، assets، trust boundary و assumptions برای هر Release چیست؟
- چه چیزهایی صریحاً خارج از تضمین‌اند؟
- Threat model چه زمانی بازبینی می‌شود؟

### NQ-10.2 — Secure Boot and Supply Chain
- Build provenance، signing key، release artifact و update metadata چگونه اعتماد می‌شوند؟
- Developer build و release build چه تفاوتی دارند؟
- Key compromise چه Recoveryای دارد؟

### NQ-10.3 — Audit and Privacy
- کدام تصمیم‌های امنیتی باید قابل بازسازی باشند؟
- logها چه داده‌ای را حذف یا pseudonymize می‌کنند؟
- retention و export permission چیست؟

### NQ-10.4 — Crash Recovery
- Kernel panic، service crash، driver crash و device failure چه recovery classهایی دارند؟
- چه stateای persistent است؟
- چگونه crash loop و recovery loop محدود می‌شود؟

### NQ-10.5 — Resource Exhaustion
- هر Subsystem چه budget و admission controlی دارد؟
- چگونه fairness بین Clientها برقرار می‌شود؟
- Emergency reserve چه مواردی را پوشش می‌دهد؟

### NQ-10.6 — Testability
- کدام قراردادها باید با model-based/property tests پوشش داده شوند؟
- کدام Raceها نیازمند deterministic scheduler/fault injection هستند؟
- چه معیارهایی مانع merge یا release می‌شوند؟

### NQ-10.7 — Desktop Acceptance
- Login، Session، App launch، windowing، input، display، audio، network و storage چه acceptance criteria دارند؟
- کدام Feature برای اولین Demo و کدام برای GA است؟
- Accessibility و recovery در چه سطحی الزامی‌اند؟

---

# NQ-11 — Vertical Slice and Milestone Definition

### NQ-11.1 — Minimum End-to-End Slice
- آیا First Slice شامل Kernel، یک User Service، IPC، Capability و Process exit است؟
- آیا Device/Storage لازم است یا Virtual Resource کافی است؟
- چه سناریوی Failure باید حتماً در Demo باشد؟

### NQ-11.2 — Authority Demonstration
- چگونه ثابت می‌کنیم Handle بدون Capability کافی نیست؟
- چگونه Delegation محدود و Denial تست می‌شود؟
- چگونه stale handle و revoked capability رد می‌شوند؟

### NQ-11.3 — Lifecycle Demonstration
- چه سناریویی نشان می‌دهد Child Resource از Parent زنده می‌ماند؟
- چه سناریویی Quarantine را نشان می‌دهد؟
- چه شواهدی Reclamation را امن اعلام می‌کنند؟

### NQ-11.4 — IPC Demonstration
- چه پیام‌رسانی bounded و async است؟
- چگونه Queue full، Peer crash و cancellation آزمایش می‌شوند؟
- چه Completion semantics نشان داده می‌شود؟

### NQ-11.5 — Observability Demonstration
- چه رویدادهایی در Trace دیده می‌شوند؟
- چگونه می‌توان request را از submission تا completion دنبال کرد؟
- چه چیزی در failure report قابل مشاهده است؟

### NQ-11.6 — Release Gate
- چه تست‌هایی برای Initial Boot، First Slice، Developer Preview و GA اجباری‌اند؟
- چه Known Issuesهایی قابل قبول‌اند؟
- چه Failureهایی Release blocker هستند؟

---

# NQ-12 — تصمیم‌گیری و مدیریت پیچیدگی

### NQ-12.1 — ADR Threshold
- کدام تصمیم‌ها ADR می‌خواهند و کدام Design Note؟
- آیا تصمیمی که یک Subsystem را تغییر می‌دهد نیاز به ADR سطح کل سیستم دارد؟
- چگونه duplicate ADR جلوگیری می‌شود؟

### NQ-12.2 — Contract Ownership
- هر Contract چه مالک فنی دارد؟
- چه کسی compatibility review انجام می‌دهد؟
- چه زمانی Contract version bump می‌خورد؟

### NQ-12.3 — Complexity Budget
- چه شواهدی برای افزودن Global Manager، Universal Object یا generic framework لازم است؟
- چگونه هزینه‌ی abstraction ثبت می‌شود؟
- چه معیارهایی باعث حذف abstraction می‌شوند؟

### NQ-12.4 — Design-to-Test Traceability
- هر Invariant به کدام Test متصل است؟
- چه چیزی در CI enforce می‌شود؟
- آیا Failure Injection برای هر P0 contract اجباری است؟

### NQ-12.5 — Decision Freeze
- چه چیزی باید پیش از Kernel Core freeze شود؟
- چه چیزی تا First Vertical Slice باز می‌ماند؟
- چه چیزی تا GA قابل تغییر است؟

---

## ترتیب پیشنهادی پاسخ‌گویی

1. **NQ-01 تا NQ-04:** اختیار، Process، Memory و IPC؛ وابستگی‌های اصلی امنیت و Lifetime.
2. **NQ-05 تا NQ-06:** I/O، Driver، Boot و Interrupt.
3. **NQ-08 و NQ-09:** Supervisor، User/Session، ABI و Runtime.
4. **NQ-07 و NQ-10:** سرویس‌های Desktop و Security/Recovery.
5. **NQ-11 و NQ-12:** Vertical Slice، Release Gate و Governance.

## شرط پایان مرحله

مرحله‌ی پرسش‌های بعدی زمانی آماده‌ی بسته‌شدن است که:
- تمام P0های OPEN-QUESTIONS پاسخ، آزمایش یا تصمیم Deferred روشن داشته باشند.
- NQ-01 تا NQ-06 به Contract Draft قابل بازبینی تبدیل شده باشند.
- برای هر تصمیم، ADR یا Design Note مناسب انتخاب شده باشد.
- هیچ پاسخ پیشنهادی به‌صورت ناخواسته Accepted معرفی نشده باشد.
- هیچ Implementation صرفاً بر اساس تکمیل پرسش‌نامه آغاز نشده باشد.
