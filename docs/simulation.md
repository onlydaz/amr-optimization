# Main Loop và kiểm chứng CNC/AMR

Mã đã chỉnh sửa nhưng chưa chạy build, cargo check/test, typecheck, benchmark, server, simulation hoặc cài dependency. Các tình huống dưới đây là hướng dẫn kiểm chứng, không phải kết quả đã đạt.

## Main Loop

Một State Owner giữ Simulation, command queue hữu hạn và pending feedback theo deadline. Start không tăng clock; Step tăng đúng một tick. Input đến hạn được áp dụng trước feedback cùng tick; thiết bị tiến từ feedback thực tế, không suy ra vị trí từ wall-clock. CycleCompleted được xác nhận OK qua QualityReported hiện có, không thêm kiểm tra chất lượng ngẫu nhiên.

Business input/feedback/claim/payload đổi làm planning_dirty. schedule xử lý StartCycle, ChangeProgram rồi transport; sau mỗi commit xét state mới. Observation cập nhật lịch sử, không sinh job/DP. Tick thuần, GET, đổi speed, pause/resume không đổi nghiệp vụ và feedback duplicate không enumerate lại. Một evaluate chỉ duyệt tập plan sinh ra một lần, giữ Smax và đại diện (U,D) theo demand để chọn bypass cuối lượt.

Scheduler đồng bộ trong Owner. Bounded enumeration thay tìm kiếm mọi lượng partial và lịch đi riêng đệ quy. Giữ blocking pool hiện tại cho Owner và serialization, không thêm worker lập lịch hoặc scheduler thứ hai.

Motion dùng steps/next_step đã commit; source AMR bỏ Picked giả. Slot được tái sử dụng sau placement. Auto kết thúc tại thao tác cuối; Manual có return_to, xác nhận arrival trước TransportCompleted. Tải giữ lại quyết định directed travel timing. Timeline/Execution cùng làm tròn từng ACK/travel/pick/place theo tick và checked overflow.

## Auto/Manual và UI

Nạp phôi Auto/Manual nằm trên hàng cấu hình thứ hai: số CNC, số AMR, phôi ban đầu, Slot LA, Nạp phôi, Cấu hình chi tiết, Áp dụng và Reset. Dropdown đổi trực tiếp, độc lập cấu hình nháp; transport đang chạy chặn đổi mode. Reset về Auto. Không còn panel riêng cho Manual hoặc đoạn hướng dẫn trên Factory Layout.

Manual chạy clock trong khi chờ công nhân. Kéo phôi vào slot hoặc click phôi rồi click slot; thao tác trả chỉ về đúng home tại LA xe đang đứng. Không nút mở/xác nhận phiên nạp, không chọn CNC đích bằng tay. Paused chờ Resume/Step để dispatch.

Nhiệm vụ LOAD từ LA dùng Useful Load Readiness: chỉ chờ khi còn cách nạp thêm hữu ích tại LA hiện tại; không cần đầy xe. UNLOAD từ CNC vẫn được xét tự động khi AMR rảnh/khỏe, cả lúc xe 0/9 và LA còn stock; không cần công nhân nạp để đi thu hồi phôi. Công nhân nạp phần hữu ích cần thiết; gate vẫn kiểm tra payload thực tế, claims và mixed payload. LOAD Manual chỉ dùng payload thực tế, không lấy tại LA; batch có thể claim thành viên còn tại LA để công nhân nạp tiếp. UNLOAD và lệnh CNC vẫn tự động. Payload nạp tay vẫn chiếm slot khi xét UNLOAD; phôi được giữ trên xe hoặc trả đúng home theo plan hợp lệ, không bỏ hàng/claim để tạo sức chứa. Không đặt ưu tiên UNLOAD tuyệt đối; giữ Bypass và quy tắc U/D trong miền hiệu quả 80% chung. Plan Manual tính chặng quay về trong T; C service vẫn kết thúc tại placement tương ứng.

Đầy 9/9 không miễn matching, full batch, DP, health hoặc route. Khi chưa có production plan, notice/trace ghi AMR, tải và lý do rejection/resource cụ thể. `search_limited` ghi rõ chưa chứng minh vô nghiệm; không tự chạy lại search mỗi tick. Cleanup giảm cargo rời hoặc chỉ đưa xe từ CNC về LA, không mở batch hoặc tự lấy lại phôi.

Ví dụ đúng cấu hình mặc định (24 phôi, AMR 9 slot; CNC-1/3 OP1 batch 6, CNC-4 OP1 batch 4, CNC-2 OP2 batch 4): Auto có thể giao CNC-1 sáu + CNC-3 ba, claim đủ 12. Ở snapshot 20 phôi OP1 + bốn OP2, Manual nạp năm OP1 + bốn OP2 có thể giao CNC-1 năm + CNC-2 bốn, claim batch sáu và bốn; một thành viên OP1 chờ công nhân nạp chuyến sau. Bypass được chọn trước, sau đó ưu tiên U/D trong miền W/T ≥ 80% Smax chung mọi AMR trong pool, rồi D tăng, W/T giảm, R tăng, J/W tăng, T tăng và ID. Không khẳng định các route này thắng timing mặc định. Ví dụ và DP chi tiết xem scheduler.md; không tự lấy tại LA hoặc StartCycle thiếu batch.

## Command và Snapshot

API schema 7, configuration schema 3. Snapshot xuất `state.current_owners` để frontend dùng cùng ownership hiện tại với core, không suy ra từ membership lịch sử. POST /api/commands nhận expected_run_id/request_id và trả 202 khi vào queue. Owner kiểm tra lại run trước mutation; request run cũ sau Reset nhận receipt lỗi, không đổi run mới. Receipt có source_run_id, result_run_id và version sau thực thi. Không dùng revision thay run identity.

Per-Workpiece Release áp dụng cả Auto và Manual: OP OK + UNLOAD Placed đúng return slot cho phép phôi sang OP tiếp theo trước khi batch cũ Closed. Membership cũ giữ nguyên; receipt là lịch sử không đảo ngược. Màn hình Phôi hiển thị owner hiện tại, màn hình Batch giữ danh sách lịch sử và phân biệt member còn giữ claim. Slot trống/thêm phôi/nạp tay dùng claim hiện tại. Khi tự kiểm tra, cho OP2 chạy xong lúc OP1 còn một member chưa UNLOAD; sau đó trả member cuối OP1 và kiểm tra CNC cũ Ready, vị trí/owner OP2 không bị thay đổi. Lặp với Pending/Hold ở OP2, QualityReported trễ và reconciliation phần UNLOAD còn lại. Frontend/backend phải cùng API 7.

Owner giữ 256 receipt qua Reset; Snapshot hiển thị 32. GET /api/commands/{request_id} chỉ đọc ledger đã xuất bản: completed hoặc unknown. Unknown không khẳng định chưa chạy. Không có tự retry mutation. Nếu run/server đổi mà chưa xác nhận receipt, UI báo kết quả chưa rõ.

Frontend lấy expected_run_id từ ref Snapshot mới nhất, bỏ Snapshot cũ theo server/version và chỉ coi thành công khi receipt/run/version khớp. Polling tiếp tục trong khi pending; tra receipt là request đọc độc lập, không chặn polling Snapshot. HTTP timeout giữ 5.000 ms. Mutation chờ kết quả rõ ràng; tab, xem chi tiết, chọn phôi và pan/zoom vẫn dùng được. Backend restart hoặc run khác không được coi là receipt thành công.

## Phép đo và nghiệm thu

Giữ makespan, throughput, CNC/AMR utilization, setup/unknown, số chuyến, phần dư và thời gian chờ. Thêm scheduler_evaluate/scheduling_pass (count, total_us, max_us). Full report có samples_us đầy đủ để tính p50/p95/max; Web summary không clone/gửi mẫu. Mẫu thời gian giữ trong cùng ngân sách phiên/lịch sử hiện có; reset xóa thống kê. Thời gian tính toán không cộng vào simulated clock hoặc ranking.

CandidateTrace có U/R và transport_rounds/useful_per_round và reference_score/within_efficiency_budget của pool đang xét; dưới ngưỡng hiệu quả không đồng nghĩa validation fail. Mỗi DecisionTrace có computation_us và số descriptor/shortlist/tập/route/rejection. Record cuối mỗi pass có scheduling_pass_us. Receipt queue_us/execution_us không bao gồm xuất Snapshot/polling. Snapshot có snapshot_build_us; header x-snapshot-serialization-us đo serialize một lần trên published version.

Mục tiêu release, cùng máy: p95 toàn scheduling pass 4 CNC/1 AMR <10 ms, 4/3 <20 ms, 10/3 <50 ms, 20/5 <100 ms. Đây là mục tiêu chưa xác nhận. Không suy p95 cả phiên từ 100 record web; dùng samples_us trong full report. Giữ horizon, seed, cấu hình và chuỗi thao tác nạp giống nhau; thay số CNC/AMR bằng editor hiện có, bảo đảm routes tương ứng.

So chất lượng với revision cũ trên các ca nhỏ chạy xong: makespan tăng <=5%, throughput giảm <=5%. Báo cả utilization, số chuyến, completed batch, tồn dư, plan count. Ca không hoàn tất ở cùng horizon phải báo riêng; không so throughput với horizon khác hoặc coi bản cũ chạy không xong là nghiệm tham chiếu. Không giữ hai implementation scheduler trong production để đo.

## Các ca người dùng cần chạy

- Auto 4/1 mặc định: Start phản hồi, clock tiến, xe chạy khi thiếu tải cũng được. Theo dõi queue/evaluate/pass riêng.
- Manual: bắt đầu khi xe trống; chờ khi Qfill>Qnow, kể cả ở 7/9 nếu còn đạt 9 hữu ích; đủ 7/9 khi target 7 thì xét ở tick tiếp theo; LA còn hàng vô ích không bắt chờ; paused không dispatch. Đối chiếu payload random nhiều OP, full batch, DP và return time.
- CNC-1 hoàn tất sáu phôi OP1, CNC-2 chờ OP2, AMR tại LA 0/9 và còn phôi LA: phải có UNLOAD hợp lệ được xét/commit. Lặp với payload nạp tay 8/9 và mixed payload bật/tắt; kiểm tra từng slot và home claim.
- Manual 9/9 nhưng recipe/quality/health/route không hợp lệ: phải có notice cụ thể hoặc cleanup được giải thích trong trace; không chỉ hiện chờ nạp tay.
- DP Q=10, {4,6}: mở 4 được, tổng 4+4 bị chặn; Q=8 mở 6 bị chặn; Q=7 mở 6 giữ dư. Tập con trượt không ngăn tổ hợp lớn hơn hợp lệ.
- Batch lớn hơn xe: membership/home không đổi qua nhiều chuyến; không StartCycle sớm; không cộng benefit quá ngân sách; bypass qua partial không reset.
- Hai LA theo cả hai thứ tự; tải đỉnh đúng khi tổng movement vượt payload; payload giữ lại và mixed payload bật/tắt; thiếu directed route; u64 overflow và timing không chia hết tick.
- Nhiều AMR: claims không trùng, payload không chuyển xe; production ưu tiên toàn cục nhưng cleanup riêng xe vẫn còn sau commit production.
- StartCycle/ChangeProgram ưu tiên cục bộ; setup không giữ AMR; Manual setup cần onboard ở xe đủ điều kiện. Local commands không tăng bypass.
- Top-K có hơn 12 descriptor: singleton vẫn được xét cho mọi descriptor; best bypass được bảo vệ; trace công khai giới hạn, không mô tả vô nghiệm toàn cục.
- Fault/Unknown ở mỗi bước, duplicate feedback, stale source, reconciliation và rollback giữ claims.
- GET/tick thuần/speed/pause-resume không đổi nghiệp vụ không tạo decision mới; search_limited cũng không lặp tìm kiếm mỗi tick.
- API Reset rồi command run cũ đang queue; receipt Reset ghi hai run; duplicate request_id không thực hiện lại trong thời hạn retention.
- Trì hoãn POST, đảo thứ tự Snapshot, restart backend, rớt mạng sau queue acceptance; không POST retry và không vị trí optimistic. Receipt ngoài cửa sổ 32 vẫn tra được trong ledger 256; unknown phải giữ đúng ý nghĩa chưa xác nhận.
- UI: Auto/Manual đổi trực tiếp không Reset draft; bỏ hướng dẫn/panel riêng; giữ drag/drop/click và nút bỏ chọn; điều hướng/pan/zoom dùng được khi pending.

Rust tests đã được viết trong core/app và module scheduler/web. Frontend chưa có test runner trong dependency hiện tại; các tình huống mạng/UI ở trên cần kiểm chứng thủ công khi người dùng chạy ứng dụng. Chưa thực thi bất kỳ ca nào trong lượt chỉnh sửa này.

### Bổ sung nghiệm thu AMR-centric

- Kiểm tra biên W/T=80% Smax, một float dưới ngưỡng, Smax tăng muộn và exclusion; demand bị ép tính Smax trong pool chứa demand đó, chung mọi AMR.
- Auto so 6 với 6+3; các recipe/continuation phù hợp cho 4+4+1; capacity khác 9; hai lượt LA giao vượt capacity nhưng peak occupancy không vượt capacity.
- Manual random OP1/OP2: không sinh LA pick; đầy/cạn giữ Full Batch/DP; UNLOAD 0/9 và 8/9 độc lập chờ LOAD; về LA và giữ home/membership.
- Đối chiếu useful_load_deliveries, useful_unload_deliveries, loose_returns với movement có stage Placed, kể cả task chưa hoàn tất. useful_deliveries_per_completed_trip chỉ dùng trip hoàn tất, gồm cleanup. Sản lượng unique vẫn dùng completed_pieces.
- peak_useful_load_utilization = tổng tải hữu ích đỉnh / tổng capacity của trip hoàn tất; không lấy số phôi giao/capacity, không gọi là utilization theo thời gian. Full report và summary cùng aggregate; duplicate feedback không tăng; Reset về 0/null.
- Giữ nghiệm thu p95 toàn pass, makespan/throughput 5% trên cùng input. Báo thêm phôi hữu ích/chuyến, tải đỉnh, số chuyến, phôi dư trả. Chi tiết kỹ thuật chỉ nằm ở Decisions/Performance, không thêm hướng dẫn dài lên Factory Layout.

D đếm từ các bước thực tế: LOAD mỗi lượt rời LA với hàng batch hữu ích (đoạn đầu ngoài LA đang giao tính một); UNLOAD mỗi lượt giao phôi batch về LA, không tính trả cargo rời. Production D>0. Một plan hai lượt LA có thể có D=2; U/D là phôi/lượt, không phải slot đỉnh. completed_transport_rounds và useful_deliveries_per_completed_round chỉ dùng task hoàn tất, không tăng bởi duplicate feedback; cleanup không tạo lượt hữu ích. Trip cũ là số plan/task. Ranking chính xác: Bypass → S≥0,8Smax → U/D giảm → D tăng → S giảm → R tăng → J/W tăng → T tăng → ID. Eligibility/N/overdue trước floor. Không thay allocation, timing rỗng 1,2 giây hoặc timing có hàng 10–11,5 giây. Ca default viết để xác nhận winner U=9,D=1,T=38,1 giây; chưa chạy test. Không hardcode 9+7 vào thuật toán.

### Bổ sung nghiệm thu Conditional Cargo Retention

Các ca dưới đây đã bổ sung mã hồi quy nhưng chưa chạy build/check/test hoặc simulation:

- Manual nạp 9, giao 7 và giữ 2 có nhu cầu OP2 trên CNC đang bận; về LA với cargo, origin/home claim còn nguyên; nạp thêm 7 vào slot trống. Fixture tăng cargo_place_ms và giảm CNC→CNC travel để giữ có lợi, không sửa default. Timing mặc định có thể chọn trả nếu loaded return làm W/T thấp hơn.
- Giữ 2, thu hồi 6 và trả 6 về LA nhưng vẫn giữ 2; LOAD chưa đủ tải không chặn UNLOAD. Không có production tiếp theo thì không cleanup trả ngay cargo hữu ích.
- Tải 8/9 cần thu hồi 6: trả 5 nếu mixed cho phép; kiểm tra từng slot không vượt capacity và không ghi cargo giữ thành đã giao. Mixed cấm phải giải phóng cargo khác Model/OP phù hợp với chữ ký chuyến thu hồi.
- Cargo Hold hoặc CNC tương lai không còn khả năng phục vụ: cleanup trả đúng home ngay cả khi Manual chưa đầy. Không tự lấy lại trong plan.
- Nhiều AMR: không mượn payload xe khác để chứng minh full membership tương lai. Nhiều LA: chỉ dùng stock/home có directed timing và trong vùng phục vụ, giữ nguyên home claim.
- Lỗi/reconciliation, chuyển Auto/Manual và Reset: cargo không thuộc movement giữ origin; device cần reconciliation không được dispatch; Reset xóa gauge và state.
- So Decisions `retained_workpiece_ids` với payload cuối plan dự kiến; so Performance `loose_cargo_onboard` với cargo Known thực tế, U/D/R và peak utilization riêng biệt. Không thêm UI Factory Layout.

Không có kết quả runtime hoặc hiệu năng được xác nhận; vẫn nghiệm thu p95 pass và makespan/throughput trên cùng cấu hình/seed/input như trên. Giữ là lựa chọn có điều kiện, không bảo đảm luôn giữ 2 ở cấu hình mặc định hoặc dự báo chính xác mọi khả năng phục vụ tương lai.

### Hồi quy Flexible Batch Membership (chưa chạy)

- Default Manual nạp w001–w009, giao 6+3; lần sau nạp w010 và w013–w020. Kỳ vọng thay w011→w013, w012→w014, giao 3+4, không LA pick; U=7,D=1 và winner T=31,3 s ở snapshot fixture. Lặp với Auto qua cùng allocation và Execution.
- Kiểm tra Scheduler không mutation, giữ đủ 6 cavity, giữ phôi đã ở CNC, dùng home của ID mới, giải phóng ID cũ, DP còn 8 không đếm trùng. Trace giữ/phôi trả dùng membership dự kiến; batch ID và bypass counter không reset.
- Proposal trùng ID, thay phôi đã ở CNC, phôi mới đã claim/còn LA, thiếu movement giao, khác AMR/LA phải bị từ chối nguyên tử; so toàn bộ State trước/sau bằng debug snapshot trong test. Proposal stale sau chuyển cargo bị từ chối.
- Task Failed có movement của ID cũ: không thay ID đó; task lịch sử vẫn validate được. Fault/reconciliation trước execution giữ membership và origin đã commit, không tự đảo thay thế.
- Matching không thay qua Lot/Model/OP hoặc nhận cargo chất lượng bị Hold. Multi-AMR và nhiều LA: không mượn cargo xe khác hoặc đổi home LA. Old member bị Hold không được xem là phôi tương đương OK. Không tự chữa chất lượng bằng membership replacement.

Không chạy build/check/test/typecheck/benchmark/server/simulation. Các expectation trên là mã hồi quy và rà soát tĩnh; chưa có kết quả thực thi. Giới hạn tìm kiếm/ranking/timing, Manual UNLOAD và điều kiện nạp vẫn như trước.

### Hồi quy Useful Load Readiness (đã viết, chưa chạy)

- Snapshot mặc định sau chuyến 6+3: nạp 3/6/7 phôi tương đương cho CNC-3 và CNC-4; kỳ vọng chờ ở 3/6, dispatch 7 với membership thay đúng ID, U=7,D=1,R=0,T=29,3 s. State không đổi khi evaluate; preview không xuất hiện trong actual trace hoặc Smax/eligibility/bypass.
- Snapshot ban đầu có thể giao 9: không đi sớm ở 7. Q=8 với batch 4/6: DP chỉ cho target 4, không cộng cavity để bắt nạp 6/9.
- CNC-4 offline/online trong lúc nạp: target đổi 7→3→7. LA vẫn còn stock nhưng không có cách bổ sung hữu ích thì không chờ. Stock tại LA khác không làm target tăng.
- Mixed OP1/OP2: bổ sung đúng OP còn thiếu; cargo OP2 chờ CNC Running chiếm slot nhưng không tăng Q hữu ích. Mixed Model không phục vụ được thì cleanup vẫn trả được trong lúc LOAD chờ.
- Nhiều AMR: preview xe trống không đổi Smax/eligibility thật và không claim hàng; input/commit sau tính lại snapshot. Bypass demand batch và Flexible Membership giữ batch ID/counter.
- Đích CNC quá chậm chỉ trong fixture: preview 9 dưới floor không bắt nạp thêm khi 7 thực tế đã phù hợp. Không đổi timing production/default.
- UNLOAD sáu phôi từ CNC-1 vẫn dispatch khi xe trống và Qfill LOAD=7. Existing UNLOAD 0/9, 8/9 và cargo retention tiếp tục được giữ.
- Nội bộ: projection có worker pickup phải bị Execution thật từ chối nguyên tử; timeline dự kiến không cộng worker pick time hay LA visit giả.

Không chạy build/check/test/typecheck/benchmark/server/simulation. Mọi expectation vẫn cần kiểm chứng; mục tiêu p95 và makespan/throughput giữ nguyên. Không có timeout hoặc cam kết target tối ưu ngoài bounded search hiện tại.
