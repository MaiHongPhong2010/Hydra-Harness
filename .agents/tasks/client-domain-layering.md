# Kế hoạch xử lý 30 vi phạm phân tầng của Web client

Status: completed
Updated: 2026-12-13T14:29:00+07:00

## Mục tiêu và phạm vi

Đưa `pnpm run verify-client-domain-graph` từ 30 vi phạm về 0 bằng cách sửa nơi định nghĩa và sử dụng mã trong `packages/client`. Giữ nguyên hành vi, API công khai, cấu hình Cordis, giao thức Host, dữ liệu phiên và 11 lệnh chat. Giữ nguyên script kiểm tra, cấu hình CI và ngưỡng coverage. Chỉ cập nhật đường dẫn đã đổi tên trong ngoại lệ hiện có của WorkspaceBrowser. Không gộp công việc này với đổi tên file Rust, HTML Preview, phát hành hay cài đặt Desktop.

Các bước dưới đây mô tả tiêu chí nghiệm thu. Phần tiến độ ghi kết quả thực tế.

## Kết quả đối chiếu ban đầu

- HEAD `df6b99491e7b2d23f22cfc2af0bacb019a92f10e` và thư mục làm việc đều trả mã thoát 1 với cùng 30 dòng. Chênh lệch 0 khi so cả số lần lặp của mỗi cặp đường dẫn. Tổng cộng 27 cặp trên 19 file, 14 khai báo chỉ dùng kiểu và 16 khai báo có giá trị JavaScript.
- Ba cặp xuất hiện hai lần gồm `contract/sessions.ts → agents/scope.ts`, `sessions/service.ts → agents/scope.ts` và `skeleton/InputBar.tsx → input/decorations.ts`. Hai cặp đầu cùng có import và re-export. Cặp sau tách import kiểu và giá trị. Gộp câu lệnh có thể giảm đếm dù phụ thuộc vẫn tồn tại.
- Hai chiều của Input và Queue gồm một import giá trị và một import kiểu. Dữ liệu này chưa chứng minh có vòng lặp JavaScript khi chạy. Cũng chưa có số đo cho thấy 30 vi phạm làm ứng dụng chậm.
- [Quy tắc thư mục](../../packages/client/AGENTS.md#directory-regime-plugin-packages) và [script kiểm tra](../../scripts/verify-client-domain-graph.ts) phân biệt API dùng chung, phần triển khai và điểm lắp ráp. [check:all](../../scripts/run-gates.ts#L239) có bước này. Không suy ra mọi job GitHub Actions đều bị chặn.
- Bốn file trực tiếp liên quan dưới đây đã có thay đổi trước khi bắt đầu. `runtime/src/client/contract/session.ts` có tải lịch sử cho `/share`. `runtime/src/client/contract/sessions.ts` và `runtime/src/client/sessions/service.ts` có tùy chọn worktree của `/branch`. `ui-workspace/src/client/WorkspaceBrowser.tsx` có thay đổi hộp đổi tên dùng chung. Các file gọi và test mới chưa được Git theo dõi cũng thuộc trạng thái cần giữ.

## Thứ tự thực hiện

| Đợt | Xử lý | Kiểu | Giá trị | Còn lại nếu làm đúng thứ tự |
| --- | --- | ---: | ---: | ---: |
| A | Khai báo công khai của runtime | 7 | 0 | 23 |
| B | Phạm vi Agent và thông báo thay đổi | 0 | 4 | 19 |
| C | Ô soạn tin và hàng đợi | 7 | 2 | 10 |
| D | Số liệu, công cụ, biểu tượng và phiên bản chat | 0 | 9 | 1 |
| E | Danh sách workspace | 0 | 1 | 0 |
| **Tổng** | **19 file nguồn** | **14** | **16** | **0** |

Làm tuần tự A rồi B vì cùng chạm `sessions/service.ts` và `runtime/index.ts`. Hoàn thiện C trước D vì cùng dùng `InputBar.tsx` và kiểu slot. E có thể chuẩn bị test riêng. Mỗi đợt có một bản thay đổi độc lập để xem lại và hoàn tác. Nếu tách tiếp, giữ mỗi lần di chuyển định nghĩa cùng thay đổi ở nơi dùng và test tương ứng.

### Trước đợt A

1. Ghi lại HEAD, trạng thái staged/unstaged/untracked và bản sao những file sẽ chạm vào thư mục riêng ngoài repo trên E:. Không lấy HEAD làm bản hoàn tác cho file đã sửa. Không dùng `reset --hard`, `clean` hoặc khôi phục hàng loạt. Nếu có thay đổi đồng thời, đối chiếu từng đoạn trước khi sửa tiếp.
2. Chạy lại kiểm tra phân tầng ở checkout thực hiện. Dùng cặp `file nguồn → đường dẫn import` kèm số lần xuất hiện làm mốc. Nếu khác bảng, phân loại phần thay đổi trước khi áp dụng các con số mục tiêu. Ghi nhận riêng kết quả test có sẵn trên cùng checkout và cấu hình.
3. Kiểm tra người dùng thực tế của khai báo, bao gồm test, module augmentation, tệp CSS, đường dẫn trong tài liệu, import động và import kiểu `import(...)`. Script chỉ tìm mẫu `from` tương đối. Tránh sửa cho qua bằng alias, import động, chuyển tiếp qua `index.ts` hoặc gom file lên thư mục gốc.
4. Đối chiếu [chuẩn slot](../notes/implemented/architecture/2026-07-22-slot-type-chain-implementation.md), [kiến trúc Web](../notes/implemented/architecture/2026-07-19-gui-web-client-architecture.md) và [quy tắc xuất API](../../packages/client/AGENTS.md#export-discipline-client-plugin-packages). Mọi API dùng chung cần có người dùng cụ thể. Tránh thêm package, service, store hoặc giá trị export công khai.

## A. Runtime chỉ phụ thuộc vào khai báo dùng chung

Gốc đường dẫn là `packages/client/runtime/src/client/`. Tách các kiểu nền trước. Giữ định nghĩa duy nhất cho từng kiểu, cho implementation dùng lại và cập nhật các export công khai sẵn có từ `index.ts`. Không chuyển nguyên service hoặc manager vào `contract/`.

| ID | File nguồn và đích hiện tại | Số dòng | Thay đổi dự kiến |
| --- | --- | ---: | --- |
| A1 | `contract/session.ts → sessions/conversation.ts` | 1 | Đưa `ConversationSnapshot` cùng các kiểu nó tham chiếu vào `contract/`. Tách kiểu node, hàng đợi, trạng thái mở và nguồn context khỏi hàm chuyển đổi, cache và cập nhật phiên. Giữ nguyên các trường và thuộc tính readonly. |
| A2 | `contract/sessions.ts → agents/scope.ts` | 2 | Định nghĩa `AgentContext` trong phần khai báo dùng chung. Cả scope và session dùng cùng kiểu. Giữ phạm vi remote của Agent và loại bỏ import lẫn re-export từ implementation. |
| A3 | `contract/sessions.ts → sessions/manager.ts` | 1 | Chuyển `SessionSearchResultItem` cùng các kiểu danh sách cần cho A4. Manager tiếp tục quản lý truy vấn, trạng thái đang tải và dữ liệu nội bộ. |
| A4 | `contract/sessions.ts → sessions/service.ts` | 1 | Tách `SessionBinding`, `SessionListState`, `SessionSummary`, `SessionProvideDescriptor`, `SessionProvideContribution` cùng `SessionListPhase` và `SubagentCatalogSnapshot`. Giữ `SessionBinding.session` là `SessionFace` và giữ `SessionsPort` hẹp cho workspace. |
| A5 | `contract/sessions.ts → sessions/pending.ts` | 1 | Tách nhóm kiểu và bộ nhận phản hồi tự chứa của `PendingInteraction`. Giữ duy nhất một lớp `PendingWait` có trường riêng tư, một `PendingInteractionMap` có thể mở rộng và API trả lời đúng một lần. Không để `contract/` quay lại import lớp nội bộ của sessions. |
| A6 | `contract/workspaces.ts → workspaces/service.ts` | 1 | Chuyển `WorkspaceListState` cùng `WorkspaceListPhase` về phần khai báo workspace. Manager và service vẫn quản lý trạng thái thật. |

**Thứ tự nội bộ** — A2, A5, A3 và A6 trước A1 và A4. Kiểm tra cả `ContextProvenanceView`, `KnownContextForm`, các kiểu payload và tên được mở rộng từ `ui-user-questions`. Nếu một kiểu kéo implementation vào theo, tách phần dữ liệu mà người dùng cần trước khi chuyển. Không tạo bản sao kiểu song song.

**Bằng chứng cần có** — TypeScript biên dịch được cả client thật và test runtime. `PendingInteractionMap['user-question']` vẫn được nhận diện. Mỗi yêu cầu approval hoặc question chỉ được trả lời một lần. Danh sách vẫn giữ lựa chọn, trạng thái chờ, tiêu đề và thông tin subagent. Các test trọng tâm gồm `conversation`, `session`, `manager`, `sessions-service`, `workspaces-service`, `client-apply` và `ui-user-questions`.

## B. Giữ đúng định danh phiên và lịch thông báo

| ID | File nguồn và đích hiện tại | Số dòng | Thay đổi dự kiến |
| --- | --- | ---: | --- |
| B1 | `sessions/service.ts → agents/scope.ts` | 2 | Đưa phần tạo và đọc scope về cùng chủ sở hữu vòng đời phiên nếu SessionRuntime vẫn là người dùng nội bộ duy nhất. `index.ts` xuất trực tiếp các tên hiện có. Bỏ re-export trung gian tại service. Nếu có người dùng nội bộ độc lập khác, giữ chủ sở hữu Agent và nối hai thao tác cần thiết tại điểm lắp ráp, không đổi API khởi tạo công khai. |
| B2 | `workspaces/manager.ts → sessions/notifier.ts` | 1 | Chuyển `Notifier` thành tiện ích thông báo chung của runtime, cùng tầng với `contract/store.ts`. Session và Workspace cùng dùng một định nghĩa. |
| B3 | `workspaces/workspace.ts → sessions/notifier.ts` | 1 | Dùng cùng tiện ích B2. Mỗi đối tượng vẫn có bộ lắng nghe riêng. Không chia sẻ một instance toàn cục. |

**Bằng chứng cần có** — Chỉ có một `kScope`. Context con giữ đúng Session ID. Listener chung và listener theo phiên nhận đúng sự kiện, hủy một phiên không ảnh hưởng phiên khác. Giữ nguyên constructor, `createScope`, `scopeOf` và đường đăng ký Typert. Kiểm tra `markDirty`, `markFrameDirty`, `notifyNow`, đọc snapshot trước flush, trường hợp không có listener và hủy đăng ký. Không tăng số lần rebuild trong cùng chuỗi thao tác. Chạy `scope`, `notifier`, `sessions-service`, `workspaces-service` và test chuyển phiên của lệnh chat.

## C. Biên soạn tin, hàng đợi và bản nháp

Gốc đường dẫn của C và D là `packages/client/ui-conversation/src/client/`. Tách kiểu trước khi thay vị trí mã chạy.

| ID | File nguồn và đích hiện tại | Số dòng | Thay đổi dự kiến |
| --- | --- | ---: | --- |
| C1 | `contract/slots.ts → input/blocks.ts` và `input/contract.ts` | 2 | Đặt `ComposerBlock`, `ComposerBlocks` và các kiểu input dùng ở nhiều nơi trong `contract/`. Giữ registry và máy trạng thái trong `input/`. `ComposerKeyboard` tiếp tục dành riêng cho InputBar. |
| C2 | `service.ts → input/blocks.ts` và `input/contract.ts` | 2 | Dùng khai báo C1 cho `ComposerBlocks`, `DraftAttachmentId`, `SessionInputResolver` và các kiểu phụ thuộc. Giữ nguyên branded ID và quyền sở hữu dữ liệu đính kèm. |
| C3 | `queue/store.ts → input/contract.ts` | 1 | Dùng `QueueRow` có sẵn trong `contract/queue.ts`, kiểu này được suy ra từ `ConversationSnapshot['queue']`. |
| C4 | `input/hub.ts → queue/store.ts` | 1 | `queueReadFaceOf` chỉ chiếu mảng từ snapshot cho InputHub. Đặt phép chiếu bên phía input nếu vẫn chỉ có một nơi dùng. Giữ nguyên `subscribe` và tham chiếu mảng, không tạo store thứ hai. Nếu cần dùng bởi cả hai phía, truyền hàm từ `apply.ts`. |
| C5 | `skeleton/InputBar.tsx → input/decorations.ts` hai lần và `input/contract.ts` một lần | 3 | Tách dữ liệu dùng chung của `InputState`, `EditRange` và các kiểu liên quan. Đặt phép tính hiển thị `deriveDecorations` và `DraftDecorations` cạnh InputBar nếu chỉ có nơi này render. Logic nhận lệnh và sửa bản nháp vẫn ở input. |

**Bằng chứng cần có** — Giữ ký tự đang nhập, vị trí con trỏ, IME, undo, tham chiếu `@` và `/`, ảnh và file. Chạy hai phiên song song để kiểm tra bản nháp không bị xóa chéo. Thử submit thất bại, nhấn Enter lặp, hủy popup, thứ tự hàng đợi, steer khi hàng đã được lấy và khi lượt vừa kết thúc. Xác nhận đọc snapshot khác không đổi tham chiếu queue và không nhân đôi subscription. Chạy `input-machine`, `input-bar`, `input-matrix`, `input-scenarios`, `input-reference-submit`, `queue-dock`, `service-orchestration` và `ui-commands`.

## D. Hiển thị chat và điều hướng phiên bản

| ID | File nguồn và đích hiện tại | Số dòng | Thay đổi dự kiến |
| --- | --- | ---: | --- |
| D1 | `conversation-nodes/turn-tail.ts → chat/turn-metrics.ts` và `skeleton/ContextMeter.tsx → chat/StatsLine.tsx` | 2 | Tách các hàm thuần `deriveTurnMetrics`, `assistantStepReading`, `contextOccupancy` và `formatTokens` thành hai module thuần `contract/turn-metrics.ts` và `contract/context-usage.ts` cho các phép tính dùng chung. Cùng dùng kiểu dữ liệu ở `contract/`. Không kéo component React, CSS hoặc store vào phần tính toán. |
| D2 | `skeleton/ApprovalPanel.tsx` và `skeleton/DetailsPanel.tsx → chat/tool-node-reader.ts` | 2 | Hai nơi dùng đều ở skeleton. Đặt bộ đọc ở đó, tiếp tục dùng `contract/chat-nodes.ts`. Giữ tra cứu trực tiếp theo ID cho approval và tìm cả lời gọi lồng nhau trong Details. |
| D3 | `chat/ContextInjectionRow.tsx`, `chat/MessageItem.tsx` và `skeleton/InputBar.tsx → reference/ReferenceIcon.tsx` | 3 | Giữ một component biểu tượng thuần, riêng trong package, với dữ liệu `kind`, `size` và `className`. Đặt kiểu mô tả ở `contract/` và phần vẽ độc lập ở `src/client/ReferenceIcon.tsx`. Không công khai component này qua `index.ts`. Chỉ dùng module chung không phụ thuộc vào miền chức năng nào. Giữ nguyên SVG và các icon đang dùng. |
| D4 | `skeleton/ConversationSession.tsx → chat/PromptVersionMenu.tsx` và `chat/useVersionNavigation.ts` | 2 | Đặt PromptVersionMenu, CSS và useVersionNavigation ở cấp nội bộ của package. Hai vị trí sử dụng vẫn giữ riêng focus và trạng thái chờ, không cần đăng ký slot mới. |

D1 và D3 chỉ dùng chung mã thuần thực sự độc lập, không dùng file chuyển tiếp. Các module này không đăng ký plugin, không đọc context và không cung cấp export mới ở `/client`. D4 là thay đổi có nguy cơ ảnh hưởng giao diện cao nhất. Trước khi tách, ghi lại điều kiện ẩn header, vị trí focus, trạng thái chờ, lỗi và điều kiện cho phép tham chiếu. Duy trì thứ tự DOM, selector CSS và thời gian sống của khóa điều hướng. Kiểm tra diff catalog slot riêng.

**Bằng chứng cần có** — Thử context chưa đo, gần giới hạn, vượt giới hạn và sau khi đổi model. Đối chiếu TTFT, token/giây, làm tròn và dữ liệu thiếu với cùng sự kiện đầu vào. Kiểm tra tool gốc, tool con, media và ID vắng mặt. Thử icon file, thư mục, phiên. Thử một và nhiều phiên bản, chọn nhanh hai lần, lỗi chọn phiên bản, quay lại, phím mũi tên, Escape và focus. Chạy `turn-metrics`, `chat-stats`, `context-meter`, `chat-view`, `skeleton`, `assembly-surfaces`, `selection-survival`, `views-type-chain` và `status-command`.

## E. Cùng một miền cho workspace browser và các hàng

| ID | File nguồn và đích hiện tại | Số dòng | Thay đổi dự kiến |
| --- | --- | ---: | --- |
| E1 | `ui-workspace/src/client/WorkspaceBrowser.tsx → rows/Rows.tsx` | 1 | Gom Browser và các hàng riêng của nó vào cùng thư mục `browser/`. Đổi đường dẫn tại `index.ts`, nơi lắp `sidebar.workspaces`, và những test dùng đường dẫn cũ. Giữ hộp đổi tên dùng chung với lệnh chat. |

Giữ `WorkspaceBrowser.module.css` ở vị trí hiện tại vì `SessionRenameDialog.tsx` và `DeleteSessionDialog.tsx` dùng chung. Đặt `Rows.module.css` cạnh `Rows.tsx` và cập nhật test cho đúng vị trí. `browser-styles` đọc trực tiếp đường dẫn CSS từ đĩa. Giữ nguyên selector, trạng thái thu gọn, kéo/thả, tìm kiếm, lựa chọn, đổi tên, tạo nhánh, lưu trữ và khôi phục. Chạy `workspace-browser`, `browser-styles`, `rows`, `tree`, `rename-assembly`, `commands` và `archived-sessions`.

## Kiểm tra và quyết định chuyển đợt

**Sau mỗi đợt**

1. Chạy `pnpm run verify-client-domain-graph`. Trước đợt E, mã thoát 1 chỉ phù hợp với kế hoạch nếu phần còn lại trùng chính xác với các vi phạm chưa xử lý. So từng cặp có tính số lần lặp. File đổi tên cần đối chiếu theo cả chủ sở hữu cũ và mới. Không chấp nhận lỗi mới bù trừ cho lỗi cũ.
2. Chạy `node node_modules/typescript/bin/tsc -b tsconfig.host.json tsconfig.client.json --pretty false`, `pnpm exec oxlint --type-aware` trên danh sách file TypeScript đã thay đổi và các test trọng tâm. So sánh API `/client`, quyền truy cập slot, module augmentation và kết quả sinh catalog. Kiểm tra cả những import mà biểu thức chính quy của script bỏ qua. Không thêm vòng phụ thuộc đồng bộ.
3. Chạy `pnpm run test:gui` cho thay đổi GUI theo hướng dẫn của package. Khi có ảnh hưởng đến bản ghép thực tế, chạy lại bài Web phù hợp ở chế độ replay. Cùng dùng Node headless, hồ sơ cô lập, cache và log trên E:. Không gọi dịch vụ tính phí. Không sửa snapshot để che thay đổi giao diện.
4. Đối chiếu `git diff --check`, file mới và diff theo từng đoạn với mốc trước đợt. Ghi kết quả thực tế, phần chưa chạy và bất kỳ khác biệt nào. Nếu một kiểm tra bị lỗi sẵn, đối chiếu với mốc ban đầu trong cùng môi trường.

**Trước khi kết luận**

- `pnpm run verify-client-domain-graph` phải in `client domain layering clean` và trả mã 0. Chạy `pnpm exec vitest run scripts/verify-client-domain-graph.spec.ts` để kiểm tra chuẩn hóa đường dẫn. Bài test này không chứng minh toàn bộ luật. Dùng mẫu ban đầu có import sai và mẫu cuối đã sửa để đối chiếu khả năng phát hiện.
- Chạy `pnpm run verify-client-packages`, `pnpm run verify-module-graph`, `pnpm run verify-ui-controls`, `pnpm run verify-client-catalog`, `pnpm run verify-cordis-api` và `pnpm run doc-sync`. Kiểm tra riêng mọi diff sinh tự động, cập nhật README bị ảnh hưởng và ghi Agent Note cho quyết định kiến trúc khi triển khai.
- Chạy `$env:HEADLESS='1'` và `$env:HYDRA_SNAPSHOT='replay'` trong PowerShell, rồi `pnpm run test:web` để build và chạy Web. Ưu tiên kiểm tra `slash-controls`, `queue-actions`, `approval-composer`, `details-session-lifecycle`, `chat-long-interactions`, `workspace-management`, `archived-sessions-settings` và kịch bản tạo Git worktree của Rust Host. Ghi riêng test bị bỏ qua. Kiểm tra coverage của file chạm tới theo yêu cầu của dự án. CI chịu trách nhiệm ma trận đầy đủ.
- Kiểm tra nhanh trên bản Web mới ghép với Rust Host bằng Chromium headless. Xác nhận `/init` vào đúng workspace, `/model` và `/reasoning` theo đúng provider, `/fast` ở cả hai nhánh hỗ trợ, `/status` không trộn tài khoản, `/MCP` theo đúng workspace. Kiểm tra `/branch` với workspace, Git worktree và trường hợp lỗi. Kiểm tra `/rename` cả hai cách, `/new`, `/Archive` và `/share` nhiều trang có xác nhận, hủy và đổi phiên.
- Đối chiếu số lần thông báo khi stream, số yêu cầu tải dữ liệu khi đổi phiên và phản hồi khi gõ trên cùng kịch bản trước/sau. Nếu xuất hiện khác biệt, dùng `pnpm run test:web:perf:built` trên bản build tương ứng để điều tra. Không đặt mục tiêu tăng tốc khi chưa có số đo. Chỉ xác nhận `check:all` xanh nếu thực sự chạy toàn bộ và đạt.

## Dừng và hoàn tác

Dừng ở đợt đầu tiên phát sinh import sai mới, sai ID phiên, thay đổi API ngoài dự kiến, mất dữ liệu, nhân đôi callback hoặc thay đổi hành vi giao diện. So với bản đã đạt gần nhất, tách phần gây lỗi, sửa rồi chạy lại kiểm tra liên quan. Nếu cần hoàn tác, đảo riêng thay đổi của đợt đó gồm file đã chuyển, đường dẫn import, test và catalog liên quan. Không ghi đè chỉnh sửa của người khác. Nếu các đợt sau đã phụ thuộc vào đợt lỗi, hoàn tác các phần phụ thuộc theo thứ tự ngược.

## Tiến độ

- [x] Đối chiếu kết quả ban đầu và phân loại đủ 30 vi phạm.
- [x] Xác định thứ tự, điều kiện nghiệm thu và cách hoàn tác.
- [x] A. Tách khai báo runtime.
- [x] B. Tách scope và tiện ích thông báo.
- [x] C. Tách input và queue.
- [x] D. Tách dữ liệu hiển thị và điều hướng.
- [x] E. Gom browser và các hàng workspace.
- [x] Xác nhận 0 vi phạm, các kiểm tra hồi quy và phạm vi diff.

## Kết quả thực hiện

A và B còn đúng 23 rồi 19 dòng theo danh sách gốc. Đã sửa các test import trực tiếp sau khi di chuyển PendingWait, ToolCallBlock và scopeOf. Kiểm tra kiểu runtime, lint và 586 ca kiểm thử đã đạt.

C, D và E còn lần lượt 10, 1, 0 vi phạm. So sánh theo từng cặp và tần suất đều khớp. Ba nhóm test lần lượt đạt 859, 244 và 193 ca, có phần trùng nhau. Bộ kiểm tra phân tầng gốc trả mã 0 trong cả hai thư mục. Đã cập nhật catalog của slot và kiểm tra sự khác biệt giữa bản cô lập với bản đang có các lệnh chat.

Bản build có 54 gói trình duyệt dùng được với Rust Host. Kịch bản Chromium headless dùng profile tạm và model loopback đã qua 11 lệnh, kiểm tra riêng Priority, High, Standard và xuất đủ 55 lượt theo đúng thứ tự. Không dùng tài khoản thật.


## Mốc Git đã kiểm tra

| Đợt | Commit | Vi phạm còn lại |
| --- | --- | ---: |
| A | `8c22261852` | 23 |
| B | `ac19164a33` | 19 |
| C | `85883955bd` | 10 |
| D | `0823ca70a4` | 1 |
| E | `59977b3f8e` | 0 |

Nhánh `codex/native-ci-20261212` đã nhận năm commit cục bộ. So sánh 111 đường dẫn cũ và mới với ảnh chụp trước khi sửa, gồm 13 file có thay đổi riêng và một lần chuyển vị trí WorkspaceBrowser. Không có chênh lệch ngoài dự kiến. Không còn nội dung staged. Bản sinh lại `docs/module-graph.md` trong thư mục chính phản ánh phụ thuộc của lệnh chat đã có sẵn. Phần này và dòng đăng ký `CommandRenameOverlay` của catalog ở ngoài năm commit.

## Kết quả xác minh

- `verify-client-domain-graph` trả mã 0 ở bản cô lập và thư mục chính. `verify-client-packages` kiểm tra 52 package. `verify-ui-controls` kiểm tra 212 nguồn UI. Đã qua kiểm tra API Cordis, Agent Note, catalog, module graph, `pnpm run doc-sync` (28/28), TypeScript Host và Client, lint theo phạm vi, `pnpm run build` và `git diff --check`.
- Đối chiếu bằng bộ phân tích cú pháp TypeScript cho thấy cùng 147 khai báo và tên export của runtime, 55 của ui-conversation và 11 của ui-workspace tại ba file index công khai so với commit gốc. Bổ sung 15 test cho đọc snapshot trước khi thông báo, token tham chiếu, tìm tool con và media, chọn phiên bản, chuyển focus và thử lại sau lỗi. Bốn file chứa 24 ca đã qua ở bản cô lập không có thay đổi từ lệnh chat.
- `pnpm run test:gui` đạt 414/414 file, 6.029 ca đạt, 2 ca bỏ qua. Lần đầu có 3 ca quá 5 giây khi chạy cùng build. Hai file liên quan qua 199/199 ca khi chạy riêng. Lần chạy toàn bộ sau khi bổ sung test cũng đạt với thiết lập gốc.
- Chạy replay trên bảy file Web liên quan, 20/22 ca đạt. `chat-long-interactions.e2e.ts:233` nhận `null` khi kiểm tra `aria-expanded` của dòng Bash. Replay còn kịch bản chưa dùng sau khi test dừng. `approval-composer.e2e.ts:108` không thấy bảng duyệt lệnh trong 60 giây. Cả hai lỗi tái hiện khi dùng bundle trình duyệt trước thay đổi với cùng Web Host. Cấu hình Windows tắt `tool-bash` và bật `tool-pwsh` tại `packages/bundle/base/cordis.patch.yml:313-319`. Ảnh lỗi duyệt lệnh hiển thị `unknown tool "bash"` trước khi tới bước xin phép. Bài lịch sử kiểm tra nút mở rộng của Bash với kết quả dạng text. Khi thiếu `resultView.card` dạng terminal, dòng thành công không có thuộc tính mở rộng. Không sửa fixture hoặc snapshot. Repo không có `session-worktree-fork.e2e.ts`. Kiểm tra tạo worktree thật bằng ứng dụng Rust với repo mẫu, xác minh có hai worktree và nội dung tệp giống nhau. Trường hợp Git trả lỗi được kiểm tra trong unit test.
- Đo bổ sung bằng cấu hình tạm trên E, thu thập cả các file được cấu hình mặc định miễn coverage. Tất cả 845 test của 63 file đều qua. Tám trong 11 module đạt 100% ở cả bốn chỉ số. Tổng hợp có 98,7% câu lệnh, 96,8% nhánh, 100% hàm và 99,35% dòng. Lệnh trả mã 1 vì ba file chưa đạt 100% từng file. Các nhánh còn thiếu nằm ở `notifier.ts` (điều kiện chặn khi không có thông báo chờ), `draft-decorations.ts` (giá trị dự phòng khi không có nhóm bắt của biểu thức chính quy), `PromptVersionMenu.tsx` (phím điều hướng do Menu xử lý trước và điều kiện chặn lựa chọn). Giữ nguyên ngưỡng và các trường hợp miễn hiện hành.
- Chưa chạy toàn bộ `check:all`, coverage toàn kho, toàn bộ Web hoặc CI từ xa. Không xuất bản hay cài đặt bản thử nghiệm.

## So sánh hiệu năng cục bộ

Ba lượt mỗi bản trên cùng Rust Host, cùng Web và sidebar. Chỉ thay bốn bundle liên quan đến runtime, conversation, workspace và catalog Cordis. Mỗi bên có 36 lần đổi phiên, 15 lần mở MCP và 420 sự kiện gõ sau khi loại hai lượt khởi động mỗi lần chạy. Đo thời gian đến khung hình tiếp theo bằng Chromium headless. Các số đo chứa chi phí của Playwright.

| Chỉ số | Trước | Sau |
| --- | ---: | ---: |
| Trung vị đổi phiên | 83,45 ms | 83,53 ms |
| P95 đổi phiên | 100,07 ms | 100,94 ms |
| Trung vị từ lúc gõ đến khung hình | 8,3 ms | 8,1 ms |
| P95 từ lúc gõ đến khung hình | 16,2 ms | 15,9 ms |
| Tải lại lịch sử trong lúc đổi phiên | 0 | 0 |
| Lượt hỏi model của phiên | 36 | 36 |
| Lượt liệt kê subagent | 28 | 28 |
| Lượt liệt kê preset | 15 | 16 |
| Lượt đọc cấu hình khi đổi phiên | 0 | 1 |
| Lượt liệt kê MCP | 15 | 15 |

Không có bằng chứng mức tăng tốc đáng kể hoặc tiết kiệm tài nguyên có thể quy cho thay đổi phân tầng. Lượt đối chiếu đầu tiên dùng hai bản Rust Host khác nhau nên không dùng làm căn cứ. Bốn bài `complex-history.perf.ts` đã lỗi ở mốc ban đầu, gồm tiêu đề danh sách, replay và kiểm tra khi tiếp tục chat. Các số trong bảng đến từ kịch bản cục bộ riêng, không thay thế bộ benchmark đó.
