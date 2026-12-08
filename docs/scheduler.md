# Bounded Plan-Based Hybrid Scheduling

Implementation đã chỉnh sửa và rà soát mã nguồn; chưa chạy build, check, test, typecheck, benchmark, server hoặc simulation. Không có kết quả hiệu năng hoặc chất lượng đã xác nhận.

## 1. Mục tiêu và kiến trúc

Factory Simulator phục vụ nghiên cứu online dynamic scheduling. Giữ một Scheduler read-only, một State Owner, Main Loop Rust và React frontend. Không thêm dependency, service layer hoặc scheduler thay thế chạy song song.

`scheduler.rs` là scheduler duy nhất. `plan.rs` chứa validation, DP và timing dùng chung. Execution sở hữu mutation, revalidate và reservation nguyên tử. Feedback mới xác nhận chuyển động, kết quả chất lượng và OP.

Điều kiện cứng: Model/Lot/chỉ số OP, program/revision, fixture/cavity, health/interlock, Known/reconciliation, directed route, claims, full membership và tải đỉnh từng bước. Một plan dùng một AMR, tối đa ba CNC khác nhau, mỗi CNC một lần và hai lượt LA. Không trộn LOAD/UNLOAD CNC hoặc chuyển phôi trực tiếp CNC→CNC.

NEW LOAD claim đủ batch trước khi vận chuyển; batch lớn hơn payload được phục vụ nhiều chuyến. CONTINUE LOAD giữ thành viên đã vận chuyển; thành viên còn tại home LA chỉ được thay theo quy tắc ở mục 10. UNLOAD giữ nguyên membership lịch sử. Member có receipt trả về LA và kết quả OP OK được nhả ownership/return slot riêng để tham gia OP tiếp theo. Không StartCycle khi thiếu phôi; UNLOAD chỉ giải phóng CNC sau khi mọi member có receipt trả về LA.

## 2. Vì sao thay tìm kiếm cũ

Qua phân tích tĩnh, generator cũ nhân các lượng partial, phân bổ nguồn, trả dư và route. Evaluate duyệt lại hai lần, rồi baseline đệ quy thêm thứ tự chuyến đơn, phân công AMR và trả dư. Observation cũng sinh job và chạy DP nhiều lần. Tất cả đồng bộ trong State Owner, nên tìm kiếm dài chặn command và đồng hồ. HTTP 202 và blocking pool chỉ tách HTTP, không giải quyết chi phí tìm kiếm.

Với D job, mỗi job có b lượng phục vụ, chỉ phần chọn job/lượng đã khoảng Σ C(D,k)b^k, k=1..3, trước route và trả dư. Baseline riêng còn có k!·A^k lựa chọn thứ tự/phân công trước các nhánh khác. Các nhóm nguồn làm tăng số phân bổ; ID tương đương đã được chuẩn hóa, không phải hoán vị mọi ID.

Đây là nguyên nhân cấu trúc đã thấy trong code; chưa đo tỷ lệ CPU của từng phần hoặc khẳng định nhánh nào gây log 24–69 giây. Transaction vẫn clone State và validate invariant trước/sau mutation; lịch sử dài và xuất Snapshot còn có thể tốn thời gian.

## 3. Generator hiện tại

Dùng **bounded enumeration với Top-K ban đầu 12 descriptor mỗi AMR**. 12 chưa phải giá trị tối ưu được chứng minh. Không có branch-and-bound, beam search hoặc ngắt theo wall-clock.

Mỗi evaluate dựng index vật liệu, FIFO readiness, phôi thuộc batch, share, occupancy và directed travel timing. Tập AMR xét transport dùng điều kiện rảnh/khỏe; nguồn công nhân có thể nạp ở LA hiện tại được index riêng; readiness LOAD được xác định sau khi duyệt candidate của xe. DP cache chỉ sống trong snapshot này. Không clone State để thử lịch.

- Descriptor mới theo recipe–Lot–OP; continuation/unload theo batch cố định. Không sinh mọi phân bổ full-batch bằng subset DFS.
- Xét singleton cho mọi descriptor, kể cả ngoài shortlist ghép.
- Shortlist xếp bypass giảm dần, lượng hữu ích ước lượng giảm dần (không vượt capacity), benefit/direct-time ước lượng giảm dần, rồi ID; lấy một mục mỗi CNC trước, bổ sung tới 12. Descriptor có singleton hợp lệ của demand bypass cao nhất được bảo vệ trong shortlist.
- Xét mọi cặp/bộ ba trong shortlist, cùng chiều và khác CNC. Tối đa 286 tập ghép trước loại trùng CNC/khác chiều. Singleton trượt DP không chặn xét tập lớn hơn.
- Chỉ liệt kê thứ tự CNC và cách chèn không quá hai lượt LA liên quan đến nguồn/home; Manual thêm các LA đích được xe phục vụ.
- Trong mỗi thứ tự ghé, cấp thành viên không trùng cho toàn tập batch. Batch khan hiếm được cấp trước theo pool.len() − batch_size tăng dần; hòa thì lượng onboard dùng được giảm dần, thứ tự CNC trên route và ID. Continuation giữ membership đã vận chuyển; thành viên chưa có lịch sử có thể được thay bằng cargo tương đương trên chính AMR theo mục 10. Trong từng batch: onboard trước, nguồn theo thứ tự LA, sau đó FIFO readiness và ID. Phần chưa vận chuyển vẫn được claim đủ membership/home; chỉ thay một-đổi-một khi commit một plan hợp lệ.
- Tại LA, đặt mọi phôi đã chọn để trả tại đây trước; Auto lấy tối đa cho các CNC sắp ghé theo thứ tự, trong sức chứa còn lại. Nếu cùng LA sẽ được ghé lại trước CNC đích thì hoãn lấy tới lượt sau; hai LA khác nhau vẫn có thể góp phôi cho một batch. Manual không lấy tại LA.
- Tại CNC, đặt mọi phôi đã chọn đang onboard hoặc lấy lượng UNLOAD lớn nhất có thể chở đến home còn nằm trên route. Slot trống đầu tiên được tái sử dụng sau khi đặt.
- Với cargo rời, mỗi stop order xét tối đa hai chính sách: giữ có điều kiện và trả hết. Chỉ trả tại home hợp lệ, không lấy lại phôi vừa trả trong cùng plan; không liệt kê subset giữ/trả theo ID. Hai chính sách trùng plan được dedup trước validation.
- Mỗi CNC trong tập phải được phục vụ lượng dương. Các movement chưa được lấy và chưa phục vụ được bỏ khỏi chuyến; không để movement đã lấy mà không đặt xong. Claims, DP và timeline kiểm tra trước khi đề xuất; Execution kiểm tra đầy đủ lại khi commit.

Tải là occupancy tại từng bước, gồm hàng giữ lại. Tổng movement có thể vượt payload nhờ hai lượt LA.

Tìm kiếm này cố ý bỏ các phân bổ nguồn/lượng trung gian. `search_limited` công khai việc giới hạn đó; kết quả không có plan không chứng minh mọi plan đều bất khả thi. `omitted_descriptors` chỉ đếm mục ngoài shortlist ghép, không đếm singleton bị bỏ.

## 4. DP, lợi ích và lựa chọn

Nhóm DP giữ Lot/chỉ số OP và cùng tập recipe phục vụ được LA nguồn/home. Máy đang bận vẫn góp cỡ batch tương lai nếu setup/chuyển program và health cho phép. Không mượn tuyến của nguồn khác. Phôi đã nhập upstream dùng return slot tương lai, chưa trở thành vật liệu dispatch; không mượn phôi chưa nhập.

```text
reachable[0] = true
reachable[n] = tồn tại b trong S: b <= n và reachable[n-b]
R(Q,S) = Q - lượng reachable lớn nhất <= Q
before = Σ R(Qg,Sg)
after  = Σ R(Qg - Ag(P),Sg)
qua DP khi after <= before
```

Cache dựng bảng remainder cho mọi lượng 0..Q một lần mỗi nhóm được dùng. Ag cộng đủ thành viên batch mới, kể cả chưa giao. Không trừ continuation/unload. Cargo onboard vẫn thuộc tồn qua home. Q=10, S={4,6}, mở 4 hợp lệ; 4+4 bị chặn. Q=8 mở 6 bị chặn, Q=7 mở 6 giữ dư 1 nên hợp lệ. DP vẫn là heuristic theo nhóm.

```text
v(r) = batch_size(r) / cycle_ms(r)
capacity(Model,OP) = Σ CNC max v(recipe phù hợp trên CNC đó)
share(r) = v(r) / capacity
w(service) = share(r) × lượng phục vụ / batch_size(r)
W = Σw; Score = W/T; J = Σw×C(service)
```

LOAD/UNLOAD có ngân sách riêng; partial cộng theo lượng, không thưởng thêm khi hoàn tất hoặc vì batch kế tiếp đang chờ. Không dùng thứ tự UNLOAD→CONTINUE→NEW, OP còn lại hoặc batch lớn làm hạng chính.

Ưu tiên **phôi hữu ích trên mỗi lượt vận chuyển trong miền suy giảm W/T tối đa 20%**, dùng chung Auto và Manual:

```text
S(P) = W(P) / T(P)
U(P) = số movement phục vụ batch được giao xong trong plan
D(P) = số lượt vận chuyển hữu ích thực tế của plan
R(P) = số movement trả cargo rời về LA, không thuộc batch
Smax = max S(P) trên mọi AMR trong production pool đang xét
miền hiệu quả: S(P) >= 0,8 × Smax
xếp hạng: U/D giảm → D tăng → S giảm → R tăng → J/W tăng → T tăng → ID
```

Bounded Bypass có ưu tiên cao nhất. Eligibility, N và overdue được xác định từ mọi plan hợp lệ sau exclusion, trước lọc hiệu quả. Nếu có demand bị ép, chỉ dùng pool chứa demand đó rồi tính Smax chung trên mọi AMR trong pool này. Plan dưới ngưỡng vẫn góp eligibility/N. Exclusion không góp Smax, đại diện hoặc eligibility. Cleanup chỉ được chọn khi không có production, giữ returns/time, duration và ID.

U/D so bằng nhân chéo u128, không chia số thực để ranking; production bắt buộc D>0. Score dùng total_cmp, ngưỡng bao gồm đúng biên 80%, không epsilon. Không có mốc riêng theo AMR. Ngưỡng không giới hạn thời gian tuyệt đối của plan. Không thưởng cargo rời, hàng giữ lại hoặc membership chỉ claim chưa giao.

D được dựng từ source và steps đã qua claims/timeline, không đếm stop template:

- LOAD: đếm mỗi lần rời một LA với hàng batch hữu ích onboard. Đoạn đầu giao hàng đang onboard ngoài LA tính một lượt; nếu sau đó tới LA lấy thêm và xuất phát tiếp thì cộng lượt mới. Nếu hành động đầu ở LA để trả hàng rời, không cộng lượt giả trước khi xuất phát. Đi qua hai LA để góp phôi cũng có hai lần xuất phát hữu ích nếu có hàng batch trên xe.
- UNLOAD: đếm mỗi lần ghé LA có place phôi batch. Nhiều place liên tiếp trong một lượt LA chỉ tính một; trả cargo rời không tạo D. Các home LA khác nhau là các lượt giao về riêng.
- Cleanup/chỉ quay về có U=0, D=0, U/D=null và không vào production pool. Di chuyển rỗng không tự tăng D. D là lượt phục vụ hữu ích, không phải tổng số chặng đường.

Một lượt enumeration giữ Smax và một đại diện tốt nhất cho mỗi (U,D) trong pool chung, cùng các pool theo demand. Trong cùng (U,D), giữ W/T cao nhất rồi R/J/W/T/ID; không giữ plan nhanh nhất nếu lợi ích thấp hơn. Khi Smax tăng muộn, đại diện cũ dưới ngưỡng bị lọc lúc chọn winner. Không giữ toàn bộ candidate, không enumeration lại. Chỉ cửa sổ trace tối đa 32 candidate phục vụ quan sát vẫn giữ winner.

```text
index → descriptors → singleton + Top-K cặp/bộ ba → stop orders
→ allocation hiện tại → claims + DP + timeline → đếm U/D/R → exclusion
→ cập nhật Smax và đại diện (U,D), pool chung và theo demand
→ eligibility/N/overdue → chọn pool → lọc S >= 0,8Smax
→ U/D giảm, D tăng, S giảm, R tăng, J/W tăng, T tăng, ID
→ Execution revalidate + reservation nguyên tử → feedback
```

U/D là phôi giao hữu ích mỗi lượt, không phải occupancy hay tỷ lệ slot đỉnh. Plan U=12,D=2 có 6 phôi/lượt, không mặc định tốt hơn U=9,D=1. Capacity lấy từ cấu hình; không dùng phần trăm đầy xe làm hạng chính giữa các AMR. Ngưỡng hiệu quả là hằng số thuật toán, không thêm cấu hình/UI điều chỉnh.

Giữ allocation tham lam hiện tại. Với batch mặc định 6/6/4 và một lượt LA, allocation cấp hết chỗ cho hai CNC đầu nên không sinh 4+4+1; đây là giới hạn đã biết, không phải Full Batch cấm partial. Không thêm nhánh phân bổ: plan chín phôi ghé ba CNC nhanh nhất cũng cần 48,1 giây, W/T chỉ bằng 68,92% Smax ban đầu nên không qua ngưỡng. 6+3 đã đáp ứng đầy tải trong kịch bản này.

Miền 80% chỉ kiểm soát heuristic W/T, không bảo đảm throughput hoặc makespan thực tế giảm tối đa 20%. Nhiều batch partial có thể giữ CNC/claims lâu hơn. Kỳ vọng giảm lượt và tăng phôi/lượt cần kiểm chứng; không bảo đảm tối ưu toàn cục hoặc luôn tìm được plan đầy xe.

Đã xóa baseline đệ quy, cache lịch đi riêng và Cost. Không còn kiểm chứng plan ghép tốt hơn lịch đi riêng trên nhiều xe.

StartCycle được xét trước. ChangeProgram theo share/(ACK + đổi program đã làm tròn), rồi ID, trước transport; setup claim batch nhưng không giữ AMR. Manual setup mới phải có vật liệu onboard trên xe rảnh/khỏe; không dùng fullness gate để mở setup. Setup vẫn là lệnh cục bộ, không giữ AMR.

## 5. Manual và bypass

Manual chỉ áp dụng cho thao tác nạp LA→AMR. Useful Load Readiness thay gate đầy tải/LA cạn: chỉ chờ khi bổ sung phôi tại LA hiện tại vào slot đang trống có thể cải thiện tải giao hữu ích theo Matching, allocation, Full Batch, DP và timing. Không dùng tổng tồn mọi LA hoặc cộng cavity trống; xem mục 11. Gate mở vẫn cần production plan thực tế hợp lệ, không nới quality, claims hoặc route.

UNLOAD từ CNC được xét tự động cho mọi AMR rảnh/khỏe, kể cả xe ở LA đang 0/9 và còn phôi nạp được. Điều kiện chờ LOAD không loại xe khỏi enumeration UNLOAD hoặc chặn revalidate/commit UNLOAD. Occupancy luôn tính payload đã nạp tay; chỉ lấy lượng còn chở được hoặc trả cargo rời hợp lệ về home trước khi lấy. Không nhả claim hay làm mất hàng giữ lại. LOAD và UNLOAD cạnh tranh bằng Bypass và quy tắc U/D trong miền hiệu quả 80% trong cùng generator, không ưu tiên UNLOAD tuyệt đối. Cleanup riêng tại LA giữ payload còn khả năng phục vụ đang chờ công nhân nạp thêm; cargo không còn phù hợp được trả ngay cả khi LOAD đang chờ bổ sung hữu ích.

LOAD chỉ dùng nguồn slot AMR thực tế; không phát sinh Picked giả. Mọi plan Manual có return_to là LA được phục vụ, tính chặng về theo hàng giữ lại trong T và hai lượt LA. Xe rảnh ở CNC có thể nhận chuyến chỉ quay về; xe chờ nạp ở LA không tự chạy sang LA khác.

Khi không có production cho một xe Manual, trace ghi riêng AMR, tải x/y, rejection và resource diagnostics của Lot onboard. Lý do được đưa ra notice trên UI; xe đầy không còn luôn mang nhãn chờ nạp tay. `search_limited` là trạng thái chờ input và không tự tìm lại mỗi tick.

Demand material dùng Lot/OP với generation của đợt mở batch; continuation/unload dùng batch ID + direction. Chuyển lịch sử khi mở batch; partial giữ counter. N là số demand có plan hợp lệ đã sinh, sau exclusion. Overdue khi bypass_count >= 2*N; không bảo đảm chờ tuyệt đối cho không gian heuristic bỏ sót hoặc khi N thay đổi.

Chỉ transport commit thành công tăng một lần theo revision cho eligible không được phục vụ. Tick, GET, evaluate, nạp tay, commit lỗi, StartCycle và ChangeProgram không tăng counter. Observation chỉ cập nhật readiness/lịch sử, không sinh batch hoặc chạy DP.

## 6. Timeline, trace và chi phí mới

Millis u64 và checked overflow cho duration/deadline. ACK, từng travel và từng pick/place làm tròn riêng ceil(d/tick)×tick. T bắt đầu từ endpoint/payload thực tế. Xe rỗng dùng empty_travel_ms; có hàng dùng directed timing. C là offset hoàn tất service; direction_complete/cnc_ready_ms chỉ xác nhận hoàn tất chiều toàn batch. Manual return nằm trong T nhưng không kéo dài C service.

Trace tối đa 32 plan và luôn giữ winner; record mặc định 200, web 100. evaluated_plans đếm plan đã qua claims/timeline; feasible_plans đếm phần còn lại sau exclusion. rejected_plans đếm lần construct/claims/DP/timeline/D bị từ chối, không suy ra số plan không sinh. route_attempts đếm stop template thử trước dedup.

CandidateTrace có useful_deliveries (U), transport_rounds (D), useful_per_round (null nếu D=0), loose_returns (R), reference_score (Smax) và within_efficiency_budget. Hai trường sau null nếu không thuộc pool production đang xét. Dưới ngưỡng vẫn có thể dispatchable về nghiệp vụ, không đồng nghĩa validation fail. Đã bỏ trường mốc/ngưỡng thời gian cũ. Trace giữ computation_us và descriptor/shortlist/combination/route/search_limited/omitted_descriptors; thời gian thực không tham gia ranking. GET/tick thuần/speed/pause-resume không đổi nghiệp vụ/replay feedback trùng không khởi động lại tìm kiếm. Business input, feedback, claim hoặc payload đổi làm dirty; commit tiếp theo dùng snapshot mới.

Với A AMR, D descriptor, K=12, L LA liên quan, I bản ghi inventory và M movement, gọi F là chi phí dựng/cấp ID, business validation và timeline của một route:

```text
evaluate ≈ index + DP + O(A·(D + K³ + 1)·max(1,L²)·F)
F gồm sort pool O(I log I), validator hiện có và occupancy projection
Timeline hiện còn các phép quét O(M·I + M²); không mặc định là O(M)
DP tables: O(Σ Qg·|Sg|) thời gian, O(Σ Qg) bộ nhớ
```

Còn chi phí business validation và lookup lịch sử; đây là mô tả thành phần tìm kiếm, không cận chặt toàn application. Không tăng số tập/stop template. Đếm U/D/R thêm O(M log M) thời gian và O(M) bộ nhớ cho bảng movement và onboard hữu ích. Production có U<=3C và D<=3; pool chung/theo demand có O((N+1)·Cmax) đại diện (U,D), cộng dung lượng plan clone; Cmax là capacity lớn nhất cấu hình. Lookup pool thêm logarithm theo kích thước bảng. Bộ nhớ còn có index, DP, shortlist, dedup từng tập và trace. Không giữ toàn bộ plan-space.

## 7. Ví dụ và timing theo cấu hình mặc định

24 phôi LOT-1/PART ban đầu ở OP1, một AMR capacity 9, một LA; CNC-1/3 OP1 batch 6, CNC-4 OP1 batch 4, CNC-2 OP2 batch 4. Cycle 60.000 ms; ACK 100 ms; pick/place 1.000 ms mỗi thao tác. Đây là tính toán từ cấu hình và code, không phải kết quả simulation đã chạy.

Xe rỗng dùng empty_travel_ms=1.200 giữa các endpoint khác nhau; xe có bất kỳ hàng nào, kể cả cargo giữ lại/phôi dư, dùng directed timing. LA→CNC-1/3/4 lần lượt 10/11/11,5 giây; CNC→CNC có hàng 10 giây. Chênh lệch này làm quay LA rỗng rẻ hơn đi tiếp CNC với hàng; không tự thay timing hoặc suy ra tốc độ thực khi chưa có quãng đường. Auto không cộng chặng về LA cuối cùng vào T; chặng về LA nằm trong cùng plan vẫn phải tính.

OP1 có W=U/16. Smax ban đầu là CNC-1 sáu phôi: 0,375/22,1=0,01696833/s; floor=0,01357466/s.

| Candidate | U | D | U/D | T (s) | W/T (/s) | Đạt floor |
|---|---:|---:|---:|---:|---:|---|
| CNC-1:6 | 6 | 1 | 6 | 22,1 | 0,01696833 | Có |
| CNC-3:6 | 6 | 1 | 6 | 23,1 | 0,01623377 | Có |
| CNC-4:4 | 4 | 1 | 4 | 19,6 | 0,01275510 | Không |
| CNC-1:6 → CNC-3:3 hoặc CNC-4:3 | 9 | 1 | 9 | 38,1 | 0,01476378 | Có |
| CNC-3:6 → CNC-1:3 hoặc CNC-4:3 | 9 | 1 | 9 | 39,1 | 0,01438619 | Có |
| CNC-4:4 → CNC-1:5 hoặc CNC-3:5 | 9 | 1 | 9 | 39,6 | 0,01420455 | Có |
| Hai lượt LA: 6+6 | 12 | 2 | 6 | 46,3 | 0,01619870 | Có |
| Hai lượt LA: 6+4 | 10 | 2 | 5 | 42,8–43,8 | 0,01460280–0,01426941 | Có |
| Ba CNC, hai lượt LA: U=13 | 13 | 2 | 6,5 | 58,8–59,8 | 0,01381803–0,01358696 | Có |
| Ba CNC, hai lượt LA: U=15 | 15 | 2 | 7,5 | 62,3–63,8 | 0,01504815–0,01469436 | Có |

Quy tắc chọn chín phôi một lượt; route 38,1 giây thắng các route chín phôi chậm hơn theo W/T. Hai cặp bắt đầu CNC-1 hòa chỉ số trước khóa ID. Không hardcode tuyến, lượng 9 hoặc lịch 9+7 trong Scheduler.

**Auto 9+7:** chuyến đầu giao CNC-1 sáu + CNC-3 ba, claim đủ 12; ba thành viên còn LA, 12 phôi khác chưa claim. DP còn 12 chia được theo {4,6}. CNC-3 chưa StartCycle. Chuyến sau giao CNC-3 ba + CNC-4 bốn, giữ membership cũ và claim thêm bốn; còn tám chưa claim. T chuyến sau từ endpoint CNC-3 là 36,3 giây, W/T=0,01205234/s và U/D=7; singleton ba/bốn có S lần lượt 0,01024590/0,01201923, đều qua floor nhưng U/D thấp hơn. Đây là chuỗi khả thi tại các snapshot đã phân tích, không phải kết quả chạy hay cam kết lịch mọi trạng thái.

6+6+4 có ba lượt LOAD, tổng transport T=67,2 giây; 9+7 có hai lượt, tổng T=74,4 giây. Giảm một lượt nhưng tăng transport 7,2 giây; hiệu quả tổng ΣW/ΣT giảm khoảng 9,68%. Chỉ tính 16 phôi OP1, chưa gồm StartCycle ACK, tám phôi còn lại, UNLOAD và OP2; không phải makespan 24 phôi. CNC-2 không nhận phôi OP1 ban đầu.

**Manual:** cùng cấu hình nhưng snapshot 20 OP1 + bốn OP2 sau gia công/return. Công nhân nạp ngẫu nhiên năm OP1 + bốn OP2. Có thể claim CNC-1 sáu OP1 (năm onboard + một ở LA), CNC-2 bốn OP2, giao 5+4 và về LA: U=9,D=1. DP OP1 còn 14 và OP2 còn 0, đều chia được; CNC-1 chờ thành viên cuối. Manual không pick LA. So hiệu quả trong pool Manual riêng của snapshot thực tế, vì T có return và không có LA pick tự động; không dùng Smax của initial Auto cho snapshot này.

U/D, tổng U và slot đỉnh là ba đại lượng khác nhau; xe không phải đầy trên mọi chặng. Retained cargo chiếm slot nhưng không được thưởng U.

## 8. Kiểm chứng do người dùng thực hiện

Không có benchmark đã chạy. Mục tiêu p95 **toàn scheduling pass**, release, cùng máy:

| Quy mô | Mục tiêu |
|---|---:|
| 4 CNC / 1 AMR | <10 ms |
| 4 CNC / 3 AMR | <20 ms |
| 10 CNC / 3 AMR | <50 ms |
| 20 CNC / 5 AMR | <100 ms |

Metrics scheduler_evaluate/scheduling_pass có count/total_us/max_us; full report có samples_us để tính p50/p95/max bằng cùng quy tắc percentile. Web summary không clone/gửi các mẫu. Scheduling pass có thể chứa nhiều evaluate/commit. Snapshot_build_us, header x-snapshot-serialization-us và receipt queue_us/execution_us đo các phạm vi khác. Phản hồi trình duyệt còn có polling 500 ms.

So cùng cấu hình, horizon, seed và chuỗi thao tác Manual: makespan tăng <=5%, throughput giảm <=5% so revision cũ trên ca nhỏ chạy xong. Báo utilization, số chuyến, batch hoàn tất, phần dư và số plan. Bản cũ không chạy xong không là baseline chất lượng hợp lệ. Ca lớn ưu tiên ngân sách thời gian nhưng vẫn báo chất lượng. Không giữ code scheduler cũ để so sánh trong production.

Metrics bổ sung từ task/steps hiện có, không lưu hệ thống thống kê riêng:

- useful_load_deliveries/useful_unload_deliveries: số movement batch có placement xác nhận, kể cả task đang chạy hoặc lỗi sau một số placement. Một phôi qua nhiều OP/chiều được tính mỗi lần phục vụ; không phải sản lượng unique.
- loose_returns: placement cargo rời về home; không tính UNLOAD batch là phôi dư.
- completed_transport_rounds: tổng D dựng từ steps của plan transport hoàn tất; cleanup/chỉ về LA đóng góp 0. dispatched_trips/completed_trips vẫn là số task/plan, không dùng thay D.
- useful_deliveries_per_completed_round: tổng U của plan hoàn tất / tổng D; chưa có lượt hữu ích trả null. Không lấy trung bình các tỷ số plan.
- useful_deliveries_per_completed_trip: tổng movement hữu ích của trip hoàn tất / completed_trips, gồm cleanup và chuyến chỉ quay về.
- peak_useful_load_utilization: Σ peak useful slots / Σ capacity của trip hoàn tất, gồm cleanup. Dựng lại tải từ source onboard và thứ tự pick/place, không dùng stage cuối làm stage ban đầu. Đây là tải đỉnh có trọng số capacity, không phải trung bình theo thời gian, không tính cargo giữ lại/phôi dư là hữu ích và không lấy U/capacity. Chưa có trip hoàn tất trả null. Feedback trùng không tăng đếm; Reset bắt đầu task ledger mới.

Test đã viết bao gồm Auto, Manual UNLOAD khi xe 0/9 còn stock LA, UNLOAD với cargo 8/9 và mixed payload bật/tắt, Manual đầy/cạn/paused, partial membership, DP không đơn điệu theo tập mở, nhiều LA, tải đỉnh, rounding/feedback, bypass, Top-K và API Reset/receipt. Bổ sung biên hiệu quả 80%/một float dưới ngưỡng, Smax tăng muộn, pool bypass có Smax riêng nhưng chung mọi AMR, exclusion, capacity 7/9 và 6+partial, cấp batch khan hiếm trước, Manual 5 OP1 + 4 OP2, tái sử dụng slot với U lớn hơn peak, cleanup không có U và metrics rỗng full/summary. Các bước kiểm chứng frontend/runtime xem simulation.md. Chưa xác nhận biên dịch hoặc kết quả của các test. Ngưỡng hiệu quả 20% không thay thế nghiệm thu makespan/throughput 5%.

## 9. Conditional Cargo Retention

Dùng lại `cargo_origins`, vị trí Known và home claim hiện có; không tạo kho cargo hoặc reservation mới. Transport được kết thúc với phôi không nằm trong movements vẫn onboard. Khi phôi trở thành thành viên batch, Execution chuyển bảo vệ home từ cargo origin sang return slot của batch; khi trả cargo rời, chỉ feedback Placed/reconciliation hợp lệ mới giải phóng origin. Phôi giữ lại không thuộc movement giao, không tăng U/W hoặc sản lượng; DP vẫn tính tồn qua home đúng một lần.

Điều kiện giữ là Quality OK, Known onboard, chưa thuộc batch được chọn và còn một khả năng ghép full membership theo Lot/Model/OP với recipe trên CNC khỏe, setup phù hợp hoặc đổi program được. CNC đang bận được xét như khả năng tương lai; không đặt lịch chờ CNC. Pool chỉ dùng stock đã nhập tại LA được phục vụ và chính xe đó, có directed timing home↔CNC; không mượn cargo xe khác. Thành viên đã dành cho toàn batch của plan hiện tại bị loại khỏi pool tương lai. Đây là kiểm tra matching/cardinality cho khả năng tương lai, không dự báo ngày CNC rảnh hay chứng minh mọi batch tương lai đều qua heuristic DP. Mỗi lần dispatch vẫn phải qua Full Batch, DP toàn plan và reservation như trước.

Mỗi route production có cargo rời xét tối đa hai phương án:

1. **Conditional:** trả cargo không còn phù hợp. Tại LA, trước lần lấy tiếp theo, trả thêm cargo theo thứ tự ID ổn định nếu thiếu slot cho lượng pickup hữu ích khả dụng (giới hạn capacity), hoặc không tương thích mixed payload. Chỉ trả tại home của phôi; không đụng membership đã claim. Phần còn lại tiếp tục nằm trên xe.
2. **Return all:** trả toàn bộ cargo rời tại các lượt home hợp lệ. Phương án này cạnh tranh bằng cùng Bypass → floor 80% → U/D → D → W/T → R → J/W → T → ID; không ưu tiên giữ một cách mặc định.

Manual luôn quay về LA, không sinh LA pickup. Công nhân nạp vào các slot trống, readiness tính occupancy gồm cả phôi giữ và phôi mới, nhưng chỉ phôi giao batch mới là tải hữu ích; lần dispatch sau matching lại payload thực tế. UNLOAD không qua gate này. Ví dụ capacity 9, giữ 2 thì có thể thu hồi 6 mà không trả 2; giữ 8 cần thu hồi 6 thì chính sách conditional trả 5 tại home trước, giữ 3, nếu mixed payload cho phép. Nếu mixed payload cấm, có thể phải trả hết cargo khác chữ ký. Các số này chỉ là ví dụ, mã dùng capacity cấu hình.

Cleanup chỉ trả cargo không còn khả năng phục vụ hoặc đưa Manual AMR từ CNC về LA; không sinh phương án trả hết cho cleanup. Vì vậy không có vòng cleanup trả ngay phôi vừa giữ rồi tự lấy lại. Khi không có production hợp lệ và cargo còn phù hợp, xe chờ công nhân/input/feedback, không chờ CNC trong một transport task. Thay đổi health, quality, stock hoặc claims làm đánh giá lại điều kiện giữ. Không bảo đảm chờ hữu hạn nếu thiếu route, CNC không thể hoạt động, cargo thuộc batch cố định hoặc bounded search bỏ sót plan; Bounded Bypass vẫn chỉ áp dụng cho production khả thi đã sinh.

Timeline tính toàn bộ occupancy thực tế, cả cargo không nằm trong movements. Giữ hàng trên chặng về dùng loaded travel và có thể chậm hơn trả rồi chạy rỗng: mặc định empty travel 1,2 giây so loaded 10–11,5 giây. Do đó ví dụ Manual nạp 9/giao 7/giữ 2 chỉ được chọn khi hiệu quả/ranking cho phép, không phải cam kết luôn giữ ở timing mặc định. Regression giữ phôi dùng chi phí đặt cargo và đường CNC→CNC riêng trong fixture để làm rõ nhánh có lợi; cấu hình production không đổi.

Cơ chế retention không cần thay Execution/domain/invariant: origin, return slot và retained position tồn tại qua task, chuyển Auto/Manual và lỗi; AMR cần reconciliation vẫn bị khóa. Reset tạo state mới và xóa cargo như trước. Cargo không nằm trong movement lỗi giữ vị trí đã biết trên AMR; reconciliation của task chỉ xử lý movement bị ảnh hưởng, không tự giải phóng home của hàng giữ.

Decision Trace thêm `retained_workpiece_ids`: payload ban đầu dự kiến còn trên xe ở cuối plan, gồm cả hàng thuộc batch khác nếu có, không phải feedback xác nhận. Metrics thêm `loose_cargo_onboard` theo AMR: gauge cargo rời Known hiện tại, không phải tổng giữ tích lũy hoặc số giao. R/loose_returns vẫn chỉ tính placement trả thật; U/D và peak useful slot utilization giữ định nghĩa riêng. Chỉ hiển thị chi tiết ở Decisions/Performance, Factory Layout dùng occupancy hiện có.

Chi phí bổ sung là index future matching cho các xe có cargo rời, quét recipe × nhóm vật liệu × pool và lookup directed timing hiện có; mỗi allocation lọc pool theo reserved. Số route template, Top-K và giới hạn CNC/LA không đổi; tối đa hai lần construct/validation cho route production có cargo, dedup trước claims/DP/timeline. `route_attempts` vẫn đếm template, rejection đếm từng lần thử chính sách. Không sinh tổ hợp theo từng phôi hoặc enumeration lại. Chưa đo ảnh hưởng p95; các mục tiêu hiệu năng và chất lượng ở trên vẫn cần kiểm chứng.

## 10. Flexible Batch Membership có giới hạn

Một Scheduler, một allocation, ranking, reservation và Execution cho Auto/Manual. Chỉ khác nguồn nạp, gate LOAD và ràng buộc về LA phục vụ công nhân. `transport_source_allowed`, `membership_source_allowed`, `matches_recipe` và `replacement_member` trong plan.rs là các định nghĩa dùng chung; nguồn để đủ membership vẫn khác nguồn được phép vận chuyển trong Manual. Future matching tiếp tục cho phép CNC bận, không bị gộp với readiness dispatch hiện tại.

Chỉ LOAD của batch Loading được thay thành viên. ID cũ phải Known tại đúng home LA, Quality OK và đúng OP của batch, chưa từng xuất hiện trong movement của batch (kể cả Failed) hoặc kết quả cycle; batch không có task đang hoạt động tham chiếu. ID mới phải Known trên chính AMR, Quality OK, cùng Lot/Model/OP, chưa thuộc batch/task khác và có cargo origin bảo vệ tại cùng LA. Recipe, cavity, batch size, batch ID và demand bypass không đổi. Không thay phôi đang trong CNC, trên xe khác, Unknown, khác LA, Hold hoặc có lịch sử vận chuyển. Đây là phạm vi bảo thủ để giữ nguyên DP và validation lịch sử.

Descriptor continuation xem lượng có thể giao bằng cùng quy tắc allocation. Trong mỗi tập CNC/route, continuation được phân bổ trước batch mới theo thứ tự hiện có, không chiếm trùng ID. Duyệt cavity/membership ổn định, chọn phôi onboard theo FIFO readiness rồi ID; không enumeration hoán đổi. Mỗi route vẫn chỉ có một allocation, rồi hai chính sách retention hiện tại. Phôi mới phải có movement/step giao ngay trong chính plan; không đổi ID chỉ để giữ hàng hoặc đặt trước cho tương lai. Thành viên được giải phóng chỉ được dùng cho dispatch ở snapshot sau.

TransportPlan thêm `membership_changes` với batch_id/old_workpiece_id/new_workpiece_id, serde default rỗng. Validator tạo overlay nhỏ của các batch bị tác động, dùng cho claims và movement; không clone State hay lịch sử để thử candidate. Cavity giữ nguyên, AMR slot lấy từ vị trí thực tế và return slot lấy từ origin của ID mới. ID cũ vẫn ở LA; bỏ batch claim của nó, không tạo origin cho phôi đang ở LA. Execution revalidate toàn plan rồi cập nhật membership, chuyển cargo origin sang batch return-slot protection và tạo task trong transaction hiện có. Lỗi rollback toàn bộ. Event `plan_prepared` ghi danh sách đổi ID để truy vết; task/movement lịch sử không bị viết lại.

DP vẫn xét toàn các batch mới của plan: phép đổi hai phôi OK cùng Lot/OP/home LA giữ nguyên Q trong từng nhóm khả năng phục vụ. Không trừ thêm cả batch continuation hoặc đếm phôi mới hai lần. New batch không được dùng ID incoming đã nhận vào continuation, và không dùng ID vừa giải phóng trong cùng plan. Retention dùng lượng chưa claim dự kiến, cộng lại thành viên cũ đã giải phóng tương ứng với incoming bị claim; không giữ index cũ như thể incoming vẫn tự do.

Ví dụ mặc định: batch CNC-3 w007–w012 đã giao w007–w009. Manual nạp w010 và w013–w020: đề xuất w011→w013, w012→w014; giao w010/w013/w014 cho CNC-3, w015–w018 cho CNC-4. w011/w012 trở lại vật liệu chưa claim tại LA, w019/w020 xét giữ/trả theo ranking cũ. Với snapshot không có production cạnh tranh khác và timing mặc định, nhánh trả 2 trước khi đi có U=7,D=1,R=2,W=0,4375,T=31,3 s; nhánh giữ 2 có T=39,6 s và trượt floor 80%. Đây là tính toán và expectation trong test chưa chạy, không phải kết quả simulation.

Bounded Bypass, Smax chung, floor 80%, U/D, R/J/W/T/ID không đổi. Thay ID không reset episode hoặc counter của batch. Chỉ feedback Placed tăng useful deliveries; commit membership không tăng U/OP/metrics sản lượng. Khi task bị từ chối hoặc reconciliation FailedAtSource, giữ membership đã commit; không tự đảo về ID cũ. Sau đó ID mới có lịch sử task và không được thay lần nữa bằng cơ chế này. Reset vẫn tạo State mới.

Chi phí mới là lọc pool onboard (không quá capacity), thử matching xác định cho các cavity còn tại LA và kiểm tra lịch sử task. Không thêm cache lịch sử, loại descriptor, quy tắc sinh route template, retention branch hay Top-K; tập descriptor/plan hợp lệ có thể tăng khi continuation trước đây thiếu đúng ID nay được phục vụ; membership overlay tăng metadata và chi phí F của một route, không tăng bậc enumeration theo tập CNC. Lookup lịch sử còn có thể tăng theo độ dài phiên; chưa xác nhận p95 hoặc kết quả hồi quy. Không triển khai Late Binding, không cải tổ transaction và không thay Factory Layout/timing.

## 11. Useful Load Readiness

Đã bỏ `load_dispatch_ready` và tập `load_ready`: không chặn sinh descriptor/continuation khi Manual chưa đầy. `membership_source_allowed` chỉ kiểm tra nguồn membership và AMR khả dụng; Actual Manual transport vẫn chỉ dùng cargo onboard. Execution không tính Qfill và không kiểm tra lại fullness policy: Scheduler quyết định readiness theo snapshot; proposal gắn run/revision, Execution revalidate vật liệu, claims, membership và timeline thật như trước.

Một lượt enumeration dùng chung descriptor, Top-K, combination, stop orders và allocation cho Auto/Manual. Với Manual idle tại LA, có slot trống và nguồn phù hợp, mỗi route/policy thử thêm một projection nạp bằng cùng construct. Chỉ lấy Known/OK có thể nạp tại LA đang đứng, vào slot trống ban đầu; không giả định trả cargo để tạo slot. Không nạp tại LA khác, không lấy nhu cầu CNC Running. Future matching của retention vẫn giữ ngữ nghĩa riêng, không trở thành nhu cầu LOAD hiện tại.

Projection có các bước pickup worker đứng đầu để kiểm tra nguồn/occupancy bằng validator chung. Chúng không phải command hay feedback. Timeline dự kiến bắt đầu sau khi công nhân đã nạp: không cộng pick time của worker hoặc tính lần nạp đó thành một LA visit của transport. Loaded travel, ACK, place, phần về LA và cargo giữ lại vẫn tính như thật. Không sửa State, origin hoặc reservation; projection không được đưa vào proposal và Manual Execution từ chối LA pickup nếu cố commit nó.

Gọi q(P) là số phôi batch được giao trong lượt rời LA đầu tiên, kết thúc ở lượt quay lại LA sau khi xe đã rời đi. Bỏ qua pickup worker/trả cargo trước khi đi. Không dùng tổng U của plan nhiều LA hoặc occupancy làm q.

```text
Qnow(a) = max q(P) từ LOAD thực tế hợp lệ, sau exclusion
H(a) = max W/T của LOAD thực tế và projection nạp bổ sung của xe a
Qfill(a) = max(Qnow(a), max q(F) với W(F)/T(F) >= 0,8 × H(a))
waiting(a) = Qfill(a) > Qnow(a)
```

H chỉ là reference cục bộ của lời khuyên nạp, dùng lại hằng số hiệu quả 80%, không phải Smax production và không phải ranking mới. Nó tránh bắt công nhân nạp thêm chỉ để phục vụ một CNC quá kém hiệu quả. Qnow không bị loại bởi reference dự kiến. Khi không có projection hợp lệ, Qfill=Qnow; gate mở không có nghĩa có production, và không bảo đảm winner giao đúng Qnow nếu Bypass/ranking chọn plan khác.

Mỗi projection chỉ giữ q→best score, không giữ plan-space hoặc candidate giả định trong trace. Candidate thật của AMR được giảm về đại diện (U,D) như trước, rồi chỉ merge vào production pool khi không còn chờ. Việc tổng hợp diễn ra ngay sau lượt duyệt xe đó, không gọi evaluate/enumerate lần hai. UNLOAD và cleanup không qua gate này. Chỉ LOAD thực tế đã sẵn sàng cùng production thực tế khác mới góp eligibility/N/Bypass và Smax chung; sau đó ranking production giữ nguyên hoàn toàn. Trace candidate thật đang chờ có readiness BusinessReady, không phải lỗi matching.

Ví dụ mặc định sau chuyến 6+3: CNC-1 Running, CNC-3 Loading 3/6, CNC-4 nhận batch 4, chưa có OP2 tại LA. Nạp w010/w013/w014 thì Qnow=3,Qfill=7, chờ; nạp thêm ba phôi tương đương thì 6→7, chờ; đủ bảy thì Qnow=Qfill=7 và có thể giao 3+4 ngay. Flexible Membership thay w011/w012 bằng cargo onboard hợp lệ. Không nạp thêm hai phôi để rồi trả: nhánh giao bảy có U=7,D=1,R=0,W=0,4375,T=29,3 s. Ở snapshot ban đầu cả ba CNC OP1 nhận hàng, bảy có thể bổ sung lên chín hữu ích nên vẫn chờ. Đây là expectation hồi quy, chưa có kết quả chạy.

Trace thêm `load_readiness` theo AMR (q_now/q_fill/waiting) và `fill_preview_attempts`, có serde default để đọc report cũ. Preview failures không tăng rejected_plans của candidate thật; route_attempts vẫn là stop template. Feasible_plans đếm business-valid candidate thật sau exclusion, chưa đồng nghĩa qua gate; eligibility được xác định sau gate, trước floor production. Timing evaluate/pass hiện có bao gồm toàn bộ chi phí preview. Decisions hiển thị readiness; trạng thái WaitingForManualLoading đọc trace mới nhất thay vì tự tính gate hoặc gọi Scheduler lại. Factory Layout và timing cấu hình không đổi.

Chi phí tăng: index nguồn Manual tại LA; tối đa một construct/projection bổ sung cho mỗi route và mỗi chính sách retention đủ điều kiện (không tăng hai chính sách), thêm claims/DP/timeline cho projection chưa dedup. Số vòng combination/route và Top-K không đổi, nhưng số descriptor có thể tăng vì giữ cả nhu cầu có thể nạp thêm. Chi phí F của route áp dụng có thể gần gấp đôi; DP dùng cùng cache snapshot. Bộ nhớ thêm O(Σ capacity AMR) score theo q cùng readiness và đại diện candidate thật của xe đang duyệt, không giữ mọi projection. Index nguồn vẫn có các phép quét inventory/task hiện có; chưa đo p95.

Manual chưa đầy trước đây có thể bỏ qua tìm kiếm LOAD; nay vẫn xét LOAD khi business input làm dirty. Vì vậy mức tăng chi phí toàn scheduling pass so với gate cũ không có cận gần hai lần; con số gần gấp đôi ở trên chỉ nói về F trên route được áp dụng. Chưa có số đo hiệu năng.

Giới hạn: canonical allocation/Top-K có thể bỏ sót cách bổ sung tốt hơn; không chứng minh target toàn cục. Projection không reserve nguồn nên nhiều xe có thể cùng thấy một cơ hội; commit/input mới làm dirty và tính lại. Xe chờ nếu công nhân không nạp phôi phù hợp; không thêm timeout. Cargo đang giữ chiếm slot thật, không giả định công nhân trả rồi đổi loại; Manual quay về LA như trước. Source/health/quality/claims thay đổi trong lúc nạp làm target thay đổi theo snapshot, không lưu target cứng hoặc đòi hàng chưa nhập.

## 12. Per-Workpiece Release

Membership lưu lịch sử batch; ownership là claim hiện tại. Một phôi được nhả khỏi batch cũ khi đồng thời có:

- Movement của đúng batch/phôi, direction UNLOAD, destination đúng return slot, stage Placed và placed_at.
- OperationResult của đúng batch/phôi/operation_index đã confirmed OK.

Thời điểm release là max(placed_at, confirmed_at). Không dùng quality hoặc location hiện tại để suy ra release. Sau khi tham gia OP2, quality Pending/Hold hoặc vị trí trên CNC khác không làm batch OP1 lấy lại ownership. Chưa có cả hai bằng chứng thì giữ claim như trước; quality Pending/NG không được nhả sớm. Closed/Cancelled vẫn không giữ claim.

State dùng cùng helper cho current owner và return-slot owner. Inventory, full membership, Flexible Membership, DP, Manual pickup, claims và validation đều nhìn ownership hiện tại. DP vẫn duyệt mỗi ID phôi một lần; phôi đã vào batch OP2 không được đếm lại như vật liệu OP2 chưa reserve. Membership của batch cũ không bị xóa hoặc chuyển sang batch mới.

UNLOAD availability và direction_complete dựa trên receipt đã trả của từng member, không so vị trí hiện tại với LA. Batch chỉ Closed khi mọi member có receipt trả về, không phân biệt quality, và không còn task giữ phần việc của batch. CNC/cavity vẫn thuộc batch cũ cho tới Closed. Một member đã vào batch mới không chặn Closed và không bị sinh UNLOAD lại. Reservation khi ghép job chỉ xét member còn sở hữu, cho phép batch OP1 và OP2 có chung ID lịch sử nhưng không giữ trùng phôi.

Feedback Placed và reconciliation đều tạo cùng chứng cứ. Unknown/reconciliation chỉ xử lý movement chưa Placed; không sửa vị trí hoặc receipt của member đã chuyển sang batch mới. QualityReported vẫn resolve đúng một OperationResult và không tăng OP lần hai. Validation giữ kiểm tra lịch sử/cavity set/Lot/kết quả OP; chỉ áp ràng buộc vị trí, tiến độ và độc quyền phôi/return slot cho member còn sở hữu. Movement chưa hoàn tất phải thuộc owner hiện tại.

Không thêm cờ release lưu trữ. Chỉ mục receipt/kết quả OK dẫn xuất nằm trong domain.rs, dùng OnceLock và Arc của thư viện chuẩn. Lần tra đầu gom lịch sử; các candidate dùng lại tra cứu BTreeMap, không quét task/result cho mỗi member của mỗi candidate. Clone transaction chia sẻ chỉ mục bất biến; Placed, QualityReported, CycleCompleted và reconciliation bỏ cache của bản State đang sửa trước khi dùng lịch sử mới. Đổi vị trí/quality hiện tại, phase hoặc tạo batch mới không thay chứng cứ đã có. Ready-time của vật liệu dùng release receipt ngay, không đợi batch Closed. Chi phí dựng lại tỷ lệ số movement/kết quả lịch sử và đối chiếu membership; chưa benchmark.

Auto/Manual dùng chung helper. Manual vẫn giữ Useful Load Readiness và quy tắc cargo home. Snapshot API 7 xuất current_owners dẫn xuất để frontend hiển thị, kéo thả và tính slot trống theo cùng quyền giữ. Metrics ready/WIP/completed dùng owner hiện tại, không đếm membership lịch sử thành WIP; completed_batches vẫn chỉ đếm Closed.

Không đổi Top-K, DP remainder, W/T, floor 80%, U/D, tie-break, Bounded Bypass, Flexible Membership, Useful Load Readiness hoặc Cargo Retention. Tập vật liệu hợp lệ có thể mở sớm hơn nên candidate, N và lịch thực tế có thể đổi. Release không bảo đảm chọn 4+4 nếu còn điều kiện khác chặn hoặc ranking chọn plan khác.

Đã viết ca hồi quy trong plans.rs cho Auto/Manual sang OP2 và hoàn tất OP2 khi batch OP1 còn Unloading; giữ receipt khi quality OP2 Pending; Closed batch cũ khi phôi ở CNC mới; quality OK đến sau Placed; Hold sau release; Unknown/reconciliation chỉ xác nhận phần chưa trả. Chưa chạy build/check/test/benchmark/server; chưa xác nhận kết quả các ca này.
