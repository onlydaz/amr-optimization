# Contract và toàn vẹn dữ liệu

## Cấu hình và compatibility

Configuration hiện dùng schema 3. `parse_configuration` và API Reset đọc schema 1/2 qua migration: loại trường đã biết `max_business_wait_ms`, đổi version, ghi giả định migration. Trường lạ khác vẫn bị từ chối; JSON trùng key vẫn bị từ chối trước deserialize.

Các trường mới:

- `config.amrs[id].allow_mixed_payload`: mặc định true; chỉ giới hạn cùng tồn tại trên xe, không cho trộn batch.
- `config.loading_areas[id].cargo_place_ms`: mặc định 1000, dương; thời gian đặt một phôi rời về slot nguồn.
- `simulation` còn tick_ms và seed. Không có ngưỡng Aging theo thời gian.

Snapshot có `api_schema_version: 7`; configuration vẫn dùng schema 3. `version` là thứ tự công bố snapshot. Frontend yêu cầu backend cùng API contract 7. State có `loading_mode: auto | manual` và `current_owners: {workpiece_id: batch_id}` dẫn xuất từ backend; membership batch vẫn là lịch sử. Không còn manual_loading_session hoặc loading_previews. Reset dùng baseline đã áp dụng trong bộ nhớ, không dùng tồn kho live hoặc nhập thêm, và trở về Auto.

Giữ Model/routing, Lot/WO và fixture/revision làm tham chiếu hiện có; không thêm luồng MES. `add_pieces` nhận `model_id` tùy chọn; bỏ trường này giữ cách chọn Lot nội bộ đầu tiên. Chọn Model dùng Lot tương ứng đầu tiên hoặc tạo tham chiếu nội bộ tối thiểu cho Model đó khi chưa có.

## API

Giữ `GET /api/snapshot` và `POST /api/commands`. GET chỉ đọc snapshot đã công bố. Command qua hàng đợi hữu hạn và State Owner; mọi request có `expected_run_id`.

Mọi command gửi `request_id` duy nhất (1–128 byte) trong envelope. POST trả HTTP 202 với `{request_id, accepted: true}` sau khi vào hàng đợi; đây chưa phải xác nhận đã thực hiện. Run lỗi/thân lệnh sai/hàng đợi đầy có thể bị từ chối ngay bằng HTTP 4xx/503. Owner kiểm tra lại run, thực hiện lệnh và công bố `command_receipts: [{request_id, source_run_id, result_run_id, version, queue_us, execution_us, error}]` trong Snapshot. Frontend chỉ hoàn tất thao tác khi thấy đúng biên nhận và Snapshot kết quả.

Owner giữ tối đa 256 biên nhận, kể cả command bị từ chối; Snapshot hiển thị 32 gần nhất. GET /api/commands/{request_id} chỉ đọc ledger đã công bố, trả server_id/version/run_id/status/receipt. status=completed khi có receipt; unknown không chứng minh chưa chạy. Ledger được giữ qua Reset trong cùng server, không bền vững qua restart. Cùng ID đang còn biên nhận không được thực hiện lần hai. Client cũ thiếu request_id bị từ chối. Biên nhận là dữ liệu phiên trong bộ nhớ, không phải nhật ký bền vững; frontend không tự gửi lại kể cả khi mất kết nối trước lúc nhận HTTP 202. Nếu không nhận được biên nhận và run/server không đổi, trạng thái kết quả chưa rõ vẫn chặn thao tác tiếp theo.

Các interaction mới nằm trong `command: {kind: "interact", action: ...}`:

```json
{"kind":"set_loading_mode","mode":"manual"}
```

Chế độ áp dụng toàn mô phỏng, chỉ đổi khi không có transport task hoạt động. Không có lệnh bắt đầu/kết thúc phiên nạp hoặc chọn CNC đích bằng tay. Auto là mặc định.

```json
{
  "kind":"move_manual_piece",
  "amr_id":"AMR-1",
  "workpiece_id":"w001",
  "source":{"kind":"loading_slot","area_id":"LA-1","slot_id":"s001"},
  "destination":{"kind":"amr_slot","amr_id":"AMR-1","slot_id":"a1"}
}
```

Trả tay đảo source/destination, với destination đúng slot nguồn được giữ tại LA xe đang đứng. Không chuyển slot AMR→AMR. Được nạp/trả thành viên batch Loading nếu batch không có task còn giữ quyền vận chuyển; claim return slot của batch được giữ nguyên. Điều này cho phép nạp tiếp batch lớn hơn xe mà không tự pickup tại LA.

Source thực tế, destination, loading_mode, health và reservation được kiểm tra tại lúc xử lý. Không yêu cầu global revision khớp cho mỗi kéo thả vì các thiết bị khác vẫn chạy. Khi timeout, frontend giữ trạng thái đang chờ cho đến khi nhận biên nhận đúng request_id; run/server thay đổi được thông báo riêng là kết quả chưa xác nhận, không coi là thành công; không gửi lại command mù quáng. Không cập nhật vị trí lạc quan. Sau mỗi lần nạp, Scheduler được xét ở tick kế tiếp, nhưng LOAD từ LA chỉ chờ khi Useful Load Readiness tìm được cách nạp bổ sung hữu ích tại LA hiện tại; không yêu cầu đầy capacity. Điều kiện này không chặn xét UNLOAD từ CNC. Paused chờ Resume/Step. Không thêm bước xác nhận kết thúc nạp trên UI; projection readiness chỉ dùng nội bộ Scheduler.

## Payload và quyền giữ

`State.cargo_origins` ánh xạ ID phôi rời trên AMR đến slot LA nguồn. Đây là claim giữ chỗ thực, bao gồm khi vị trí đang Unknown. Không cho nhập thêm phôi vào slot đó. Vào batch sẽ chuyển claim sang `BatchMember.return_slot`; trả rời được xác nhận sẽ giải phóng claim.

Phôi trên CNC luôn thuộc batch hoạt động. Phôi trên AMR có thể thuộc batch hoặc là cargo có nguồn được giữ. Những batch loading/awaiting setup có thể giữ thành viên đã nạp sẵn trên xe. Không tạo batch giả để hợp thức hóa payload.

Manual chỉ cho công nhân nạp tại LA xác nhận, khi xe không có task vận chuyển, fault, busy hoặc reconciliation. Không khóa toàn bộ tồn kho LA; các thao tác được kiểm tra lại và commit nguyên tử. LOAD thiếu tải tiếp tục chờ công nhân nếu LA còn phôi có thể nạp theo claims/mixed payload. UNLOAD chỉ cần AMR rảnh/khỏe và plan hợp lệ; xe 0/9 ở LA vẫn được xét. Validator kiểm tra readiness LOAD riêng theo direction, không dùng làm cổng chung cho transport. Nạp hết số có thể nạp tại LA thì được xét partial, không miễn Full Batch hoặc DP. Manual không tạo movement tự lấy từ LA; CNC UNLOAD vẫn tự động; tải đỉnh bao gồm cargo nạp tay đang giữ trên xe và mọi thao tác trả cargo phải giữ đúng home/claim cho tới khi được xác nhận.

## Plan, task và feedback

`TransportPlan` chứa AMR, direction, các batch mới đầy đủ, `membership_changes`, movement, danh sách `TransportStep {workpiece_id, placing}` và `return_to: Endpoint | null`. Manual liệt kê LA quay về hợp lệ, tính chặng cuối theo payload thực tế và yêu cầu arrival trước TransportCompleted. Chặng về vẫn tính trong giới hạn 2 lượt LA. Transport chỉ đưa xe từ CNC về LA có thể không có movement/step; không sinh Picked giả. Auto giữ return_to=null.

Một movement gắn batch tùy chọn; null biểu diễn trả cargo rời. `Task.batch_id` nullable cho transport chỉ trả cargo hoặc quay về LA; `Task.batch_ids()` lấy mọi batch thật của movement. Task giữ cùng return_to như plan đã commit. Reconciliation Completed của task có return_to đòi hỏi endpoint quay về đã được xác nhận.

`TaskKind::Transport` giữ steps và next_step. Phôi nguồn AMR bắt đầu tại stage Picked theo vị trí đã xác nhận; không phát sinh sự kiện Picked mới. Các bước lấy/đặt có thể xen kẽ theo plan, nhưng feedback phải đúng cursor, source, endpoint và stage. Slot có thể được tái sử dụng sau khi phôi trước đã được đặt; tải đỉnh được kiểm tra bằng occupancy từng bước.

Execution dùng validator chung để revalidate toàn plan, gồm DP tổng batch mới. Commit nguyên tử CNC/cavity, mọi thành viên batch kể cả chưa chở, return slots, payload, AMR và task. Proposal gắn run/revision; sau commit tính lại cho AMR còn rảnh.

Feedback mới được chấp nhận làm đổi vị trí hoặc OP. ID feedback trùng cùng payload là idempotent; khác payload bị từ chối. StartCycle vẫn yêu cầu full batch đủ điều kiện; simulator gửi QualityReported OK sau CycleCompleted qua cổng xác nhận hiện có.

UNLOAD chỉ đóng batch và giải phóng CNC khi mọi thành viên có receipt UNLOAD Placed tới return slot và không còn task giữ phần việc của batch. Không đòi phôi đã trả phải còn nằm tại LA: chúng có thể đã sang OP tiếp theo. Member có receipt này và OperationResult OK đã confirmed của đúng batch/phôi/OP được nhả ownership và return slot riêng, giữ nguyên membership lịch sử. Timeout/fault không tự tạo receipt hoặc nhả phần claim chưa được xác nhận. Reconciliation xác nhận từng phôi và khớp một prefix hợp lệ của steps; không cho đảo ngược bước đã xác nhận. Trả cargo đã được xác nhận trong reconciliation cũng giải phóng đúng home claim.

## Decision và thống kê

Candidate là toàn plan với services, timeline, W, Score=W/T, J và bypass. useful_deliveries/transport_rounds/useful_per_round/loose_returns là U/D/U÷D/R; D đếm từ source/steps thực tế, production D>0. reference_score là Smax chung mọi AMR trong pool đã chọn bằng Bypass; within_efficiency_budget kiểm tra S≥0,8Smax. Hai trường sau null khi không thuộc pool đang xét. Dưới floor vẫn có thể dispatchable về nghiệp vụ. Đã bỏ các trường mốc/ngưỡng thời gian cũ. Thứ tự: Bypass, floor, U/D giảm, D tăng, S giảm, R tăng, J/W tăng, T tăng, ID. Eligibility/N/overdue trước floor. Service giữ completion offset, direction_complete, cnc_ready_ms; trace giữ search diagnostics hiện có.

Metrics thêm useful_load_deliveries, useful_unload_deliveries, loose_returns theo placement thực tế; useful_deliveries_per_completed_trip và peak_useful_load_utilization chỉ trên trip hoàn tất, gồm cleanup. Peak utilization = Σ tải hữu ích đỉnh / Σ capacity, không phải U/capacity hoặc tỷ lệ theo thời gian; chưa có trip trả null. Trường Rust mới có serde defaults để đọc report cũ. Configuration schema và API command giữ nguyên.

`evaluated_plans` đếm plan đã qua claims/timeline; `feasible_plans` đếm phần sau exclusion. `rejected_plans` đếm lần construct/claims/DP/timeline/D bị từ chối, không nhân cho route chưa sinh. Descriptor ngoài shortlist vẫn được xét singleton. N/bypass chỉ nói về demand có plan hợp lệ đã sinh.

`SimulationStatus::SearchLimited` serialize thành search_limited, khác khẳng định blocked do invariant nghiệp vụ. Không tự enumerate lại nếu không có business change. Notice đưa lý do Manual x/y, full batch/DP/route/claim và resource diagnostics ra UI.

Snapshot thêm snapshot_build_us; response có header x-snapshot-serialization-us. Receipt timing không bao gồm Snapshot/polling. Metrics scheduler_evaluate/scheduling_pass có count/total_us/max_us; full report thêm samples_us, Web summary bỏ mẫu. DecisionRecord có scheduling_pass_us trên record cuối của mỗi pass.

Client dùng ref Snapshot mới nhất đã chấp nhận để tạo expected_run_id. Receipt thành công phải khớp request_id, source_run_id, server và version không vượt Snapshot; result_run_id phải là run đang hiển thị. Snapshot cũ bị bỏ theo server/version. HTTP 409 chỉ refresh Snapshot, không retry mutation. Read-only UI vẫn dùng được trong lúc pending; mutation chờ receipt.

Memory giữ wait milliseconds để đo lường và bypass_count để lựa chọn. `ServiceWait.bypass_forced` thay `aging_promoted`; không còn priority_class, remaining_operations hoặc trip_sequence. Bypass chỉ cập nhật sau transport commit thành công một lần theo revision; local command và thao tác nạp tay không cập nhật counter.

Giới hạn trace là trình bày; tìm kiếm ghép riêng có Top-K ban đầu 12 và phân bổ xác định. Chưa chạy build/typecheck/test hoặc mô phỏng; compatibility và toàn vẹn runtime còn cần người dùng kiểm chứng.

completed_transport_rounds là tổng lượt hữu ích từ task hoàn tất; useful_deliveries_per_completed_round là tổng U / tổng D, null nếu D=0. dispatched_trips/completed_trips đếm plan/task; cleanup không tăng D. Peak slot utilization là phép đo riêng, không phải U/D. D LOAD đếm LA departure có hàng hữu ích/đoạn đầu ngoài LA, UNLOAD đếm productive LA delivery visits. Không đổi cấu hình hoặc thuật toán đếm lượt; membership metadata xem hợp đồng bên dưới.

## Conditional cargo retention

TransportPlan không cần movement cho cargo được giữ nguyên onboard; task hoàn tất vẫn giữ vị trí và `cargo_origins`/home claim. Khi được chọn vào batch, origin chuyển sang batch return slot trong commit nguyên tử; khi trả cargo rời, feedback Placed hoặc reconciliation hợp lệ mới bỏ origin. Không giải phóng home theo kết thúc task hoặc theo dự đoán Scheduler. AMR có reconciliation vẫn bị khóa, Reset xóa state như trước.

Candidate có `retained_workpiece_ids` (serde default rỗng): ID của payload ban đầu dự kiến còn onboard sau plan, không phải số đã giao và không cộng U/W. Metrics có `loose_cargo_onboard` (serde default map rỗng): số cargo rời Known đang ở mỗi AMR và có origin, gồm cả phôi vừa được công nhân nạp. Gauge này không phải lịch sử giữ phôi; Unknown không được báo thành cargo Known. `loose_returns` tiếp tục đếm placement thực tế. Không đổi schema cấu hình, timing hay command API; không thêm panel Factory Layout.

Scheduler chỉ xét hai chính sách giữ có điều kiện/trả hết cho production, dùng ranking chung hiện có. Cleanup chỉ trả cargo không còn phù hợp; hàng còn khả năng ghép full membership được giữ để tránh chu kỳ cleanup trả rồi lấy lại. Future matching không claim batch tương lai, không chờ CNC trong task; mọi dispatch sau vẫn qua Full Batch/DP/claims và đọc lại payload thực tế.

## Flexible membership contract

TransportPlan bổ sung `membership_changes` (serde default `[]`), mỗi mục gồm batch_id, old_workpiece_id và new_workpiece_id. Đây là đề xuất, không phải movement hoặc feedback. Execution chỉ chấp nhận batch Loading, ID cũ OK đúng OP còn Known tại home và chưa có lịch sử movement/cycle, không có task active tham chiếu batch; ID mới OK cùng Lot/Model/OP trên chính AMR, chưa claim và có origin ở cùng home LA. Giữ nguyên cavity, recipe, batch size và batch ID. ID mới phải được giao trong plan; cấm dùng lại ID vừa giải phóng trong cùng plan.

Claims/movement validation dùng membership overlay đã kiểm tra; DP và retention giữ nguyên số lượng trong nhóm Lot/OP/home. Commit membership, chuyển origin của phôi mới sang batch return slot và tạo task nguyên tử. ID cũ ở LA mất batch claim; không đổi vị trí/OP. Event plan_prepared ghi cặp ID cũ→mới. Task Failed/Unknown không tự đảo membership đã commit; lịch sử task và reconciliation không đổi. Batch demand/bypass không reset, thay ID không cộng metrics giao phôi.

Trường membership_changes là bổ sung additive với default rỗng để đọc report cũ. Không thay configuration schema, command shape, State Owner hoặc Execution flow. Decisions hiển thị danh sách thay thế; Factory Layout và timing giữ nguyên. Một pipeline dùng chung cho Auto và Manual, nguồn LA tự động vẫn bị cấm trong Manual.

## Useful Load Readiness contract

DecisionTrace có `load_readiness: {AMR: {q_now, q_fill, waiting}}` và `fill_preview_attempts`, serde default rỗng/0. Qnow là lượng giao batch của lượt xuất phát đầu có thể thực hiện bằng payload thật; Qfill không nhỏ hơn Qnow, chỉ xét nạp thêm từ LA hiện tại vào slot đang trống, với cùng allocation/DP/timeline và ngưỡng hiệu quả hiện tại. H của readiness là reference riêng theo xe, không được trộn vào Smax production.

LOAD đang chờ không góp eligibility/N hoặc pool chọn production; UNLOAD và cleanup không bị chặn. Candidate thật business-valid đang chờ serialize readiness=business_ready. Projection không xuất hiện trong candidates/proposal, không tạo claims hoặc feedback. Execution chỉ nhận và revalidate transport thật; không tính lại Qfill và không còn gate đầy tải. Mode Manual vẫn từ chối movement LA pickup trong plan thực thi. WaitingForManualLoading dùng kết quả trace gần nhất của owner, không enumerate trong GET/status.

Metrics thời gian evaluate/pass đã bao gồm preview; counters evaluated/feasible/rejected là candidate thật, fill_preview_attempts đếm riêng số lần thử projection. Không thay ranking production, wire shape TransportPlan, membership change, cấu hình hoặc timing. Không thêm panel Factory Layout.
