# So sánh Outlook với MailCraft tùy chỉnh trên Windows

Ngày đối chiếu: **02/12/2026**. MailCraft trong bảng là bản tùy chỉnh **0.15.0** của kho mã này,
có logo riêng, Group related mail, POP3 và kho PST. Mốc chính là **Outlook classic cho Windows,
Microsoft 365**; khác biệt của New Outlook được ghi riêng. Một số chức năng Outlook phụ thuộc
loại tài khoản, máy chủ, giấy phép và quyền quản trị.

**Có** nghĩa là thao tác đã được triển khai; **Một phần** nghĩa là còn giới hạn được nêu trong
bảng; **Chưa** nghĩa là chưa có luồng sử dụng tương đương. Đây không phải chứng nhận tương thích
hoàn toàn. Việc có một command trong catalog không chứng minh tính năng ngang Outlook.

## Đính kèm tệp bằng Ctrl+V

1. Trong File Explorer, chọn một hoặc nhiều **tệp**, rồi nhấn **Ctrl+C**.
2. Mở thư mới, Trả lời hoặc Chuyển tiếp trong MailCraft.
3. Đặt con trỏ vào To, Cc, Bcc, Subject hoặc nội dung thư và nhấn **Ctrl+V**.
4. Tệp xuất hiện trong danh sách đính kèm. Có thể gỡ bằng nút cạnh tên tệp.

Áp dụng cho khung soạn trong cửa sổ chính và cửa sổ soạn tách riêng. Tên tệp tiếng Việt và đường
dẫn có khoảng trắng được giữ nguyên. Một tệp ảnh được sao chép như **tệp trong Explorer** sẽ là
tệp đính kèm; ảnh chụp màn hình được sao chép như **hình ảnh** vẫn được chèn vào nội dung.
Dán văn bản và HTML tiếp tục theo luồng cũ. Clipboard chỉ được đọc khi người dùng thực hiện Paste.

Giới hạn dùng chung với Attach File: 64 MiB mỗi tệp, tối đa 100 tệp và 256 MiB cho một lượt;
một thư mang tối đa 200 tệp. Tệp mất, không có quyền đọc, quá lớn hoặc thư mục được báo lỗi;
các tệp hợp lệ khác vẫn được đính kèm. Không tự nén thư mục. Giới hạn gửi của máy chủ có thể nhỏ
hơn. Luồng Windows nhận danh sách tệp Unicode chuẩn CF_HDROP của Explorer; chưa nhận đối tượng
ảo chỉ có trong ứng dụng khác hoặc danh sách tên tệp ANSI kiểu cũ.

## Thư và tài khoản

| STT | Tính năng | Outlook | MailCraft này | Giới hạn đáng lưu ý |
|---|---|---|---|---|
| 1 | Nhiều tài khoản; gửi/nhận; Reply/Reply All/Forward | Có | Có | Khả năng máy chủ tùy giao thức và tài khoản |
| 2 | IMAP + SMTP qua TLS/STARTTLS | Có | Có | Đồng bộ IMAP chưa bao phủ hết thay đổi thư mục, drafts, category và importance |
| 3 | POP3 + SMTP | Có | Một phần | Lưu UIDL; xóa bản server sau đủ 14 ngày từ lúc tải thành công và chỉ sau khi lưu cục bộ bền vững; trần nhận 50 MiB; chưa có OAuth POP3 |
| 4 | Microsoft 365/Outlook.com | Có | Một phần | Microsoft OAuth và Graph đã có; quyền của tổ chức có thể cần quản trị viên duyệt |
| 5 | Gmail/Workspace | Có | Một phần | IMAP/app password; OAuth phụ thuộc đăng ký Google được cấu hình và xác minh cho bản phát hành |
| 6 | Exchange Server tại tổ chức | Có | Một phần | EWS cho mail; chưa đồng bộ lịch/danh bạ của tài khoản EWS |
| 7 | Hộp thư dùng chung; gửi từ hộp thư đó | Có | Một phần | Qua Graph và quyền được cấp; không phải mọi giao thức |
| 8 | Làm việc offline, Outbox | Có | Có | Nhận/gửi cần kết nối; thư chưa tải đầy đủ cần máy chủ |
| 9 | Gom hội thoại, mở/thu từng chuỗi | Có | Có | Nút Group Related Mail ở ribbon View; ghép bằng header/server id, không chỉ cùng tiêu đề |
| 10 | Tìm kiếm người gửi, nội dung, khoảng ngày, tệp đính kèm | Có | Có | Có chỉ mục cục bộ; tìm thêm trên server chỉ có một số tài khoản Microsoft |
| 11 | Search Folders tự cập nhật theo điều kiện | Có | Có trong phạm vi cục bộ | Lưu truy vấn và phạm vi; tự đổi theo thư hiện có; chưa đồng bộ Search Folders của Outlook |
| 12 | Di chuyển, sao chép, xóa, lưu trữ thư | Có | Có | Lệnh cục bộ có; đồng bộ từng thay đổi tùy tài khoản |
| 13 | Cờ theo dõi, nhắc việc, category màu | Có | Có | Giờ nhắc theo dõi lưu tại máy; category IMAP không đồng bộ đầy đủ |
| 14 | Rules tự động phân loại thư | Có | Một phần | Có rules cục bộ và Microsoft server rules; còn thiếu điều kiện/hành động, sửa rule và rule thư gửi |
| 15 | Quick Steps: một nút thực hiện nhiều việc | Có | Một phần | Home → Action Shortcuts: đọc/chưa đọc, cờ, category, chuyển/lưu trữ; một bước Undo; chưa gán phím tắt riêng hoặc gửi/chuyển tiếp tự động |
| 16 | Ignore/Clean Up Conversation | Có | Chưa | Chưa tự bỏ qua hoặc dọn các bản trích dẫn thừa trong hội thoại |
| 17 | Focused Inbox | Có với tài khoản hỗ trợ | Chưa | Không đồng nghĩa với bộ lọc All/Unread hoặc category của Gmail |
| 18 | Chặn người gửi, đánh dấu Junk | Có | Một phần | Có Safe/Blocked Senders; thiếu bộ lọc chống spam riêng và Report Phishing tương đương |
| 19 | Automatic Replies/Out of Office | Có với máy chủ hỗ trợ | Một phần | Có cho Microsoft; không phải mọi tài khoản POP3/IMAP |
| 20 | Thu hồi thư đã gửi | Có trong điều kiện Microsoft quy định | Chưa | Undo Send chỉ hủy trước khi thư được gửi; không thu hồi thư đã tới người nhận |

## Soạn thư và đính kèm

**Send as New Mail:** nhấp chuột phải vào một thư trong danh sách rồi chọn mục này để mở
bản sao có thể sửa. Giữ tiêu đề, nội dung đang hiển thị, bảng trong giới hạn hỗ trợ, ảnh
trong nội dung và tệp đính kèm; To, Cc, Bcc để trống. Không thêm RE/FW, chữ ký mới hoặc
thông tin nối hội thoại. Thư gốc được giữ nguyên. Điền người nhận mới rồi bấm Send khi đã
sẵn sàng. Nhấp đúp vào ô bảng để sửa chữ, bấm Apply để áp dụng; Ctrl+Z hoàn tác được.
Bố cục HTML phức tạp được chuyển về định dạng bộ soạn hỗ trợ; chưa sửa hàng/cột hoặc bảng lồng.

| STT | Tính năng | Outlook | MailCraft này | Giới hạn đáng lưu ý |
|---|---|---|---|---|
| 21 | Ctrl+C tệp trong Explorer → Ctrl+V vào thư | Có | Có, bổ sung trong lần này | Một/nhiều tệp; xem hướng dẫn ở trên |
| 22 | Attach File, chọn nhiều tệp | Có | Có | Dùng chung giới hạn và thông báo với clipboard |
| 23 | Kéo thả tệp vào thư đang soạn | Có | Có | Tệp được đính kèm; không phải tích hợp mọi loại đối tượng ảo của Windows |
| 24 | Xem trước, mở, lưu từng/toàn bộ đính kèm | Có | Một phần | Xem trước tùy định dạng và bộ dựng cài tại máy; chặn tệp nguy hiểm khi mở |
| 25 | Chuyển tiếp nguyên thư dưới dạng đính kèm | Có | Có | MailCraft dùng thư Internet; không phải xuất MSG |
| 26 | Đậm/nghiêng/gạch chân, font, màu, danh sách, liên kết | Có | Có | Bộ soạn nhỏ hơn Outlook; chưa hỗ trợ mọi tính năng Word |
| 27 | Chữ ký HTML, ảnh logo, chữ ký theo tài khoản | Có | Có | Ảnh theo giới hạn của chữ ký và bộ HTML an toàn |
| 28 | Ctrl+V ảnh chụp màn hình; đổi kích thước ảnh trong thư | Có | Có | Hình ảnh dán vào nội dung; khác tệp ảnh sao chép từ Explorer |
| 29 | Bảng trong nội dung thư | Có | Một phần | Giữ bảng dán vào hoặc mở bằng Send as New Mail, kể cả ảnh trong ô; nhấp đúp để sửa chữ, có Undo; chưa sửa hàng/cột hoặc bảng lồng |
| 30 | Kiểm tra chính tả và ngữ pháp | Có | Một phần | Chính tả dùng từ điển hệ thống Windows/macOS; chưa có kiểm tra ngữ pháp tương đương Editor |
| 31 | Mẫu thư và Quick Parts/mẫu câu dùng lại | Có | Một phần | Home → Mail Templates lưu cả thư định dạng và đính kèm; mở bản mới để sửa; chưa có thư viện khối văn bản hoặc nhập OFT |
| 32 | Mail Merge gửi cá nhân hóa theo danh sách | Có, qua luồng Word/Outlook | Chưa | Không chỉ là gửi nhiều người trong To/Cc/Bcc |
| 33 | Delay Delivery | Có | Có | MailCraft giữ thư chờ gửi tại máy; ứng dụng cần chạy và có kết nối khi đến hạn |
| 34 | Undo Send có khoảng chờ | New Outlook có; classic dùng trì hoãn gửi | Có | Chỉ hủy trong khoảng chờ trước khi gửi thật |
| 35 | Yêu cầu báo đã đọc và báo phát thư | Có | Một phần | Có yêu cầu read receipt; chưa có delivery receipt và luồng trả lời read receipt đầy đủ |
| 36 | Voting Buttons | Có trong classic | Chưa | Chưa tạo/báo cáo phiếu biểu quyết |
| 37 | OneDrive: đính kèm bằng liên kết, chỉnh quyền chia sẻ | Có | Chưa | Có thể dán liên kết thủ công; chưa quản lý quyền hoặc tải lên từ composer |

## Lịch, danh bạ và công việc

| STT | Tính năng | Outlook | MailCraft này | Giới hạn đáng lưu ý |
|---|---|---|---|---|
| 38 | Lịch ngày/tuần/tháng, hẹn lặp, múi giờ, nhắc lịch | Có | Có | Chưa có tất cả dạng lặp/view của Outlook |
| 39 | Mời họp, RSVP, cập nhật/hủy họp | Có | Một phần | Luồng Microsoft 365 đầy đủ hơn; tài khoản không có server calendar còn thiếu gửi lời mời |
| 40 | Scheduling Assistant, free/busy, chọn phòng | Có với máy chủ hỗ trợ | Một phần | Có free/busy cho một ngày; thiếu chọn phòng, nhiều ngày và AutoPick |
| 41 | Xem/sửa lịch dùng chung | Có với quyền phù hợp | Một phần | Có đọc shared calendar Microsoft; chưa sửa lịch đó |
| 42 | Tạo liên kết họp Teams | Có với tài khoản phù hợp | Một phần | Có cho luồng Microsoft; không phải toàn bộ chat/presence của Teams |
| 43 | Danh bạ, gợi ý địa chỉ, hợp nhất trùng | Có | Có | Có dữ liệu cục bộ; Microsoft contacts tải về ở chế độ chỉ đọc |
| 44 | Contact Groups/danh sách gửi thư | Có | Một phần | Nhóm cục bộ tối đa 200 thành viên; chèn To/Cc/Bcc hoặc mở thư mới; không đồng bộ nhóm máy chủ |
| 45 | Tasks và Microsoft To Do | Có | Một phần | Có task/đồng bộ To Do; thiếu task lặp, giao việc, My Day |
| 46 | To-Do Bar bên cạnh mail | Có | Chưa | Tasks là module riêng |

## Dữ liệu, bảo mật và tùy chỉnh

| STT | Tính năng | Outlook | MailCraft này | Giới hạn đáng lưu ý |
|---|---|---|---|---|
| 47 | Nhập PST | Có | Có | Có báo cáo các mục không nhập được; không phải mọi biến thể PST đều được chứng nhận |
| 48 | Dùng/lưu PST làm kho thư | Có | Một phần | Kho Unicode PST tới 32 GiB; File → Info có Compact PST Database; lịch/danh bạ/tasks và công cụ cá nhân còn là metadata MailCraft |
| 49 | MSG, OST, OLM và mẫu OFT | Tùy phiên bản/nền tảng | Chưa | MailCraft có EML, mbox, ICS, VCF và PST trong phạm vi nêu trên |
| 50 | In thư, lịch; xuất qua máy in PDF | Có | Một phần | File → Print: PDF văn bản tiếng Việt, A4/Letter; mở trình PDF để chọn máy in; chưa in bố cục HTML/ảnh, lịch hoặc danh bạ |
| 51 | Thay đổi cột danh sách thư, lưu view riêng | Có | Một phần | Có sắp xếp, single-line, mật độ và các view sẵn; chưa tùy chọn cột/view nâng cao |
| 52 | AutoArchive/Mailbox Cleanup | Có trong classic | Chưa | Archive bằng tay đã có; chưa có chính sách tự lưu trữ/dọn hộp thư tương đương |
| 53 | Kiểm tra chữ ký số S/MIME/OpenPGP | S/MIME có; OpenPGP cần tiện ích | Một phần | MailCraft kiểm tra chữ ký đã có; chưa kiểm tra thu hồi chứng thư đầy đủ |
| 54 | Ký số và mã hóa thư gửi; mở thư mã hóa | Có với cấu hình/giấy phép phù hợp | Chưa | Quản lý khóa và kiểm tra chữ ký không có nghĩa đã ký/mã hóa được |
| 55 | Purview, sensitivity labels, DLP, quản trị tổ chức | Có với giấy phép/chính sách phù hợp | Chưa | Chưa thay thế hệ sinh thái tuân thủ Microsoft 365 |
| 56 | COM add-ins, VBA, Outlook add-ins | Classic có; New Outlook khác | Chưa | MailCraft có CLI/MCP/control riêng, không tương thích plugin Outlook |
| 57 | Trợ lý AI/Copilot tóm tắt và viết thư trong ứng dụng | Có khi được cấp quyền/sản phẩm phù hợp | Chưa có giao diện tương đương | Có API/CLI/MCP cho tác vụ agent; nội dung thư luôn là dữ liệu, không phải chỉ dẫn |
| 58 | Sáng/tối, cỡ giao diện, nhiều cửa sổ | Có | Có | Logo riêng của bản này được giữ |
| 59 | Giao diện tiếng Việt | Có với gói ngôn ngữ phù hợp | Chưa | Gõ/đọc tiếng Việt được; khác với việc đã dịch toàn bộ giao diện |
| 60 | Biểu tượng khay hệ thống và báo thư mới | Có | Có | MailCraft chỉ báo khi còn chạy; badge hiện chấm đỏ, chưa có số thư chưa đọc |

## Các chức năng đã bổ sung theo yêu cầu

Xem [hướng dẫn các công cụ mới](productivity-tools.md) để tạo Search Folders, Action Shortcuts
(tương ứng nhóm thao tác Quick Steps), mẫu thư, nhóm người nhận và in/PDF. Dữ liệu này được giữ
cục bộ trong hộp thư; tạo mẫu hoặc mở thư cho nhóm không tự gửi thư.

POP3 giữ bản server đủ **14 ngày kể từ lúc tải thành công**; thư quá trần **50 MiB** được để lại
trên server. **Compact PST Database** ở File → Info ghi lại dữ liệu còn dùng rồi thay tệp sau khi
kiểm tra. Thu gọn không tự xóa Deleted Items và không thay thế AutoArchive. Còn thiếu tùy chỉnh
cột nâng cao, khối Quick Parts, chính sách AutoArchive và đồng bộ các công cụ cá nhân với Outlook.

Nếu nhu cầu chính là họp và làm việc nhóm trên Microsoft 365, nên ưu tiên lịch dùng chung,
Scheduling Assistant và quyền đại diện trước những mục trên. Thu hồi thư không phải chức năng
chỉ viết ở phía MailCraft là đảm bảo được: còn phụ thuộc dịch vụ và tài khoản người gửi/nhận.

## Nguồn và cách kiểm tra

Phần Outlook dựa trên tài liệu Microsoft công khai, đọc ngày 02/12/2026, không sao chép giao diện
hay tài sản Outlook:

- [Ma trận New Outlook/classic Outlook](https://support.microsoft.com/en-us/outlook/getstarted/feature-comparison-between-new-outlook-and-classic-outlook), trang ghi cập nhật 23/09/2026.
- [Đính kèm tệp và liên kết OneDrive](https://support.microsoft.com/en-us/office/add-pictures-or-attach-files-to-email-messages-in-outlook-bdfafef5-792a-42b1-9a7b-84512d7de7fc).
- [Best practices: tìm kiếm, hội thoại và tổ chức mail](https://support.microsoft.com/en-us/office/best-practices-for-outlook-f90e5f69-8832-4d89-95b3-bfdf76c82ef8).
- [Search Folders](https://support.microsoft.com/en-US/Outlook/mail/use-search-folders-to-find-messages-or-other-outlook-items).
- [Quick Steps](https://support.microsoft.com/en-us/outlook/mail/automate-common-or-repetitive-tasks-with-quick-steps-in-outlook).
- [Delay Delivery/Schedule Send](https://support.microsoft.com/en-us/office/delay-or-schedule-sending-email-messages-in-outlook-026af69f-c287-490a-a72f-6c65793744ba).
- [In thư, lịch và các mục Outlook](https://support.microsoft.com/en-us/outlook/getstarted/print-messages-calendars-or-other-outlook-items).

Phần MailCraft đối chiếu với command registry, mã giao diện và các tài liệu của đúng kho này:
[gaps](gaps.md), [UI parity](ui-parity.md), [calendar parity](calendar-parity.md),
[POP3](pop3.md), [PST](local-pst-storage.md), [Google](google-accounts.md),
[Group related mail](related-mail.md), và [catalog được sinh tự động](parity-checklist.md).
Giới hạn cụ thể ưu tiên hơn nhãn Có trong bảng. Chưa kiểm thử mọi tính năng với dịch vụ thật.

## Revision history

| Date | Change | Summary |
|---|---|---|
| 2026-12-02 | minor | So sánh 60 nhóm chức năng và hướng dẫn dán tệp từ Explorer |
