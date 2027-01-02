# AI 에이전트 연동 (MCP)

정책 13의 부위별 구간과 제출 예시는 [의도분류_구간_에이전트_가이드.md](../의도분류_구간_에이전트_가이드.md) 또는 `animation_guide {"topic": "intent"}`에서 확인하세요.

Claude 같은 AI가 AnimStudio를 직접 조작하게 합니다. "오른팔을 조금 더 벌려 줘"라고 말하면 AI가 본을 움직이고 키를 찍고 그림으로 확인합니다.

연결을 맡는 것은 `anim_mcp.exe`입니다. MCP는 AI가 다른 프로그램의 기능을 쓰게 해 주는 약속된 연결 방식입니다.

| 하려는 일 | 볼 페이지 |
|------|------|
| 처음 연결한다 | [AI 연결하기](#AI 연결하기) |
| 화면을 보며 함께 고친다 | [창을 켜고 함께 작업하기](#창을 켜고 함께 작업하기) |
| 창 없이 맡긴다 | [창 없이 맡기기](#창 없이 맡기기) |
| 고칠 곳을 알려 준다 | [마커로 AI와 주고받기](#마커로 AI와 주고받기) |
| 무엇을 시킬 수 있는지 본다 | [할 수 있는 일](#할 수 있는 일) |

## AI 연결하기

`anim_mcp.exe`를 AI 프로그램에 한 번 등록합니다.

### 준비

1. AnimStudio를 받은 곳에서 `anim_mcp.exe`도 받습니다.
2. `AnimStudio.exe`와 **같은 폴더**에 둡니다. 창 없이 작업할 때 그림을 찍으려면 같은 폴더에 있어야 합니다.

### Claude Code에 등록하기

PowerShell에서 실행합니다. 경로는 실제 위치로 바꾸세요.

```
claude mcp add animstudio -- "C:\경로\anim_mcp.exe"
```

### 다른 AI 프로그램에 등록하기

MCP 설정 파일에 다음을 넣습니다. 경로의 `\`는 두 번씩 적습니다.

```
{
  "mcpServers": {
    "animstudio": { "command": "C:\\경로\\anim_mcp.exe" }
  }
}
```

### 따라 하기: 연결됐는지 확인하기

1. 등록한 뒤 AI 프로그램을 다시 켭니다.
2. AnimStudio를 켜고 캐릭터를 엽니다.
3. AI에게 "AnimStudio에 지금 무엇이 열려 있는지 알려 줘"라고 합니다.
4. 캐릭터의 본 수와 클립 이름을 맞게 말하면 연결된 것입니다. 앱의 상태 줄에도 `MCP 실행: get_scene_info`가 나옵니다.

### 잘 안 될 때

- **AI가 AnimStudio 도구가 없다고 합니다.** 등록한 경로가 맞는지 보고, AI 프로그램을 완전히 껐다 켜세요.
- **포트가 겹칩니다.** 앱과 `anim_mcp.exe`는 내 컴퓨터 안에서 `127.0.0.1:18745`로 이야기합니다. 다른 프로그램이 이 번호를 쓰면, 환경 변수 `ANIMSTUDIO_RPC_PORT`를 **두 프로그램 모두** 같은 값으로 정하고 다시 켭니다.

```
setx ANIMSTUDIO_RPC_PORT 18800
```

## 창을 켜고 함께 작업하기

AnimStudio 창이 켜져 있으면 AI의 명령이 **열린 창에 바로** 반영됩니다. `scene`을 지정하면 그 작업실에서 실행하고, 생략하면 현재 탭을 사용합니다.

### 알아 둘 것

- AI가 한 편집도 `Ctrl+Z`로 되돌릴 수 있습니다.
- AI가 현재 탭에서 모델이나 프로젝트를 새로 열면 **내가 열어 둔 작업이 바뀝니다.** 맡기기 전에 저장하세요.
- 창을 최소화해도 명령은 실행됩니다.
- AI가 현재 탭을 편집하면 재생이 멈춥니다. 따로 작업하려면 다른 작업실 이름을 지정하세요.
- 창을 두 개 켜면 먼저 켠 창만 AI와 연결됩니다.

### 따라 하기: 손목 고쳐 달라고 하기

1. 프로젝트를 `Ctrl+S`로 저장합니다.
2. 어색한 프레임으로 갑니다. 예를 들어 24프레임입니다.
3. AI에게 "지금 열린 클립 24프레임에서 오른손목이 꺾여 보여. 아래팔과 나란하게 펴 주고, 앞뒤 5프레임은 자연스럽게 이어 줘"라고 합니다.
4. 화면에서 바뀌는 것을 보고, 재생해서 확인합니다.
5. 마음에 안 들면 `Ctrl+Z`를 누르고 무엇이 이상한지 다시 말합니다.

**프레임 번호, 왼쪽·오른쪽, 원하는 모양**을 함께 말하면 한 번에 맞을 때가 많습니다. "이상해"보다 "24프레임에서 오른쪽 팔꿈치가 몸에 붙어 있어"가 낫습니다.

### 잘 안 될 때

- **AI가 응답이 없다고 합니다.** 앱에 파일 고르는 창이 열려 있으면 명령을 못 받습니다. 그 창을 닫으세요. 30초가 지나면 AI 쪽에서 실패로 봅니다.
- **AI가 다른 클립을 고쳤습니다.** AI는 지금 열린 클립을 고칩니다. 고칠 클립을 먼저 고르거나 이름을 말해 주세요.

### 응답을 기다리다 시간이 초과되면

창이 요청을 받은 뒤 일반 명령은 30초, 동작 검증·생성 등은 120초, 내보내기와 `run_production_checks`는 600초까지 실행을 기다립니다. 이 시간이 지난 뒤에도 대기열에 있는 요청은 실행하지 않습니다. 이미 시작한 작업은 계속될 수 있습니다. 구버전 연결에서 대기 제한을 보내지 않으면 대기열에서 자동으로 취소되지 않습니다.

예를 들어 `duplicate_clip`을 보낸 뒤 30초 동안 응답이 없었다면 같은 작업실에서 `get_scene_info {}`로 클립 목록을 먼저 확인하세요. 복사본이 생겼으면 다시 보내지 마세요. 파일을 저장하거나 내보냈다면 대상 경로의 파일도 확인하세요.

## 창 없이 맡기기

AnimStudio 창이 꺼져 있으면 `anim_mcp.exe`가 화면 없이 혼자 작업합니다. 여러 파일을 한꺼번에 맡길 때 편합니다.

### 설정과 조작

- AI에게 **불러올 파일**, **할 일**, **저장할 자리**를 모두 알려 주세요. 열려 있는 것이 없으니 AI가 짐작할 수 없습니다.
- AI가 그림으로 확인하려면 같은 폴더에 `AnimStudio.exe`가 있어야 합니다.
- 결과는 저장하거나 내보내야 남습니다. "프로젝트로도 저장해 줘"라고 하면 나중에 창에서 이어서 고칠 수 있습니다.

### 따라 하기: 동작 하나 맡기기

1. 한 창에서 작업하거나 창 없이 같은 서버를 사용합니다.
2. AI에게 이렇게 말합니다. "`D:\Work\Knight.fbx`에 `D:\Work\mixamo_walk.fbx`를 옮겨 줘. 발이 미끄러지지 않게 하고, 반복되게 만들어서 `D:\Work\out\Knight_Walk.fbx`(언리얼용)와 `D:\Work\out\Knight_Walk.animproj.json`으로 저장해 줘. 앞과 옆에서 찍은 그림도 보여 줘."
3. 그림을 보고 고칠 점을 말합니다.
4. 다 되면 AnimStudio를 켜고 `Knight_Walk.animproj.json`을 열어 직접 재생해 봅니다.

### 따라 하기: 표정까지 넣어 FBX로 받기

1. AI에게 이렇게 말합니다. "`D:\Work\Hero.fbx`를 열어 표정 이름을 알려 주고, 0초에는 무표정, 0.5초에는 `jawOpen` 0.8과 `mouthSmile` 0.4가 되게 해서 `D:\Work\out\Hero_Talk.fbx`(언리얼용)로 저장해 줘."
2. AI가 부르는 순서는 이렇습니다.
   - `load_model {"path":"D:\\Work\\Hero.fbx"}`
   - `new_clip {"name":"Hero_Talk","duration":1}`와 `submit_production_intent`: 왜 만드는 표정인지 먼저 적습니다. `attack_type`은 `none`, `style.action`은 `gesture`입니다.
   - `list_morphs {"time":0}`: 표정 이름과 그 시각의 값이 나옵니다. 파일에 있던 표정 키도 이미 들어와 있습니다.
   - `set_morph {"time":0,"weights":{"jawOpen":0,"mouthSmile":0}}`
   - `set_morph {"time":0.5,"weights":{"jawOpen":0.8,"mouthSmile":0.4}}`
   - `capture_viewport {"times":[0,0.5]}`: 얼굴이 달라지는지 그림으로 봅니다.
   - `run_production_checks {}`: 통과해야 다음 명령이 파일을 만듭니다.
   - `export_fbx {"path":"D:\\Work\\out\\Hero_Talk.fbx","preset":"unreal","clips":["Hero_Talk"]}`
3. 표정 키만 담긴 파일은 `load_anim`으로 얹습니다. 답의 `morphs`가 들어온 표정이고, `morphs_not_on_model`이 있으면 이 모델에 없는 이름이라 화면에 나타나지 않습니다.

### 여러 AI에게 동시에 맡기기: `scene`

창이 열려 있으면 해당 이름의 작업실(Room)에서 격리 실행됩니다. 이름을 생략하면 현재 보고 있는 탭에서 실행합니다. 다른 작업실의 편집과 `capture_viewport`는 현재 탭의 재생이나 선택을 바꾸지 않습니다. [AI에게 작업실 나눠 주기](#AI에게 작업실 나눠 주기)에 예시가 있습니다.

- `scene`은 비어 있지 않은 이름입니다. 처음 보는 이름은 빈 작업실을 만듭니다. `main`과 `default`는 모두 메인입니다.
- `batch`는 바깥에 한 번만 넣습니다. 안쪽 호출에 넣으면 거절합니다.
- 창 없이 같은 서버를 쓰면 한 번이라도 `scene`을 지정한 뒤에는 편집과 조회에 이름이 필요합니다. `animation_guide`와 아래 관리 도구 네 가지는 예외입니다. 관리 도구는 `scene`과 별개로 지정한 작업실을 다룹니다.
- `list_rooms {}`의 `rooms`에는 작업실마다 `name`, `is_main`, `is_active_tab`, `model_name`, `clip_count`, `clip_names`, `play_time`이 있습니다. 창이 없으면 마지막으로 선택한 작업실이 활성입니다.
- `create_room {"name":"a","clone_from":"main"}`은 클립까지 복제합니다. `copy_clips:false`면 Stand 또는 빈 클립만 남깁니다. `clone_from`을 빼면 빈 작업실입니다.
- `merge_room_clips {"from_room":"a","to_room":"main","clips":[0,"Walk"]}`는 0번과 Walk를 가져옵니다. `clips`를 빼면 전체, `to_room`을 빼면 메인입니다. 동명 클립은 새 이름으로 추가하며 `overwrite:true`일 때만 교체합니다. 대상 작업실에서 `undo` 한 번으로 취소합니다.
- `close_room {"name":"a"}`은 보조 작업실을 닫습니다. 작업실마다 `save_project`로 별도 파일에 저장한 뒤 닫으세요.

**따라 하기: 두 몬스터를 동시에**

1. 한 창에서 작업하거나 창 없이 같은 서버를 사용합니다.
2. 첫 작업자에게 "모든 호출에 `"scene":"laborer"`를 넣어라", 둘째에게 "`"scene":"hound"`를 넣어라"고 알려 줍니다.
3. 첫 작업자: `load_model {"path":"D:\\Work\\Laborer.fbx","scene":"laborer"}`. 둘째: `load_model {"path":"D:\\Work\\Hound.fbx","scene":"hound"}`.
4. 어느 쪽이든 `get_scene_info {"scene":"laborer","bones":false}`를 부르면 하인 모델만 나옵니다.

### 잘 안 될 때

- **`이 서버는 여러 작업자가 scene으로 장면을 나눠 쓰고 있습니다`라고 거절됩니다.** 다른 작업자가 `scene`을 쓰기 시작했습니다. 자기 호출에도 `scene` 이름을 넣으세요. 이름 없이 하던 작업은 `"scene":"default"`로 이어 갑니다.
- **작업 중에 창을 켰더니 명령이 거절됩니다.** 창 없이 하던 작업과 창의 작업이 섞이지 않게 막은 것입니다. 모델이 있는 모든 작업실을 `%TEMP%` 폴더에 `animstudio_mcp_kept_`로 시작하는 별도 프로젝트로 저장합니다. 안내에 나온 작업실 이름과 파일 경로를 맞춰 `open_project`로 여세요. 저장에 실패한 방은 서버 메모리에 남으며 다음 호출 때 저장을 다시 시도합니다.
- **FBX로 못 내보냅니다.** Blender 설치 없이 AnimStudio 자체적으로 FBX 7.4 바이너리를 내보냅니다. 그러니 설치 문제가 아니라, 저장할 폴더가 없거나 같은 이름의 파일이 다른 프로그램에 열려 있는 경우입니다. [FBX 내보내기](#FBX 내보내기)를 보세요.

## 마커로 AI와 주고받기

말로 시간을 설명하기 어려우면 타임라인에 [마커](#마커)를 찍고 이름에 할 말을 적습니다. AI는 마커의 시간과 이름을 읽을 수 있고, 마커를 찍을 수도 있습니다.

### 따라 하기: 고칠 곳 세 군데 알려 주기

1. 재생하다가 이상한 곳에서 멈추고 `M`을 누릅니다. 예를 들어 12, 24, 40프레임입니다.
2. **마커 ▼**를 열고 이름을 차례로 `준비 더 길게`, `오른손목 꺾임`, `왼발 미끄러짐`으로 바꿉니다.
3. AI에게 "마커에 적은 대로 고쳐 줘"라고 합니다.
4. 고친 뒤 마커 버튼을 눌러 그 프레임으로 가서 하나씩 확인합니다. 다 된 마커는 **×**로 지웁니다.

### 거꾸로 AI에게 받기

"이 공격의 준비, 타격, 회복이 시작되는 곳에 마커를 찍어 줘"라고 하면 타임라인에서 구간을 바로 볼 수 있습니다.

### 잘 안 될 때

- **AI가 마커가 없다고 합니다.** 마커는 클립마다 따로 있습니다. 마커를 찍은 클립을 골라 두세요.
- **편집 후 마커 시간이 달라졌습니다.** `trim_clip`은 범위 밖 마커를 지우고 걸친 구간 마커는 범위 안쪽만 남긴 뒤, 남긴 구간의 시작을 0초로 맞춥니다. `retime_segments`는 키와 같은 방식으로 마커의 시작과 끝을 새 시간에 맞춥니다.
- **같은 이름의 마커를 옮기고 싶습니다.** `add_marker`는 이름이 같아도 시각이 다르면 둘 다 남깁니다. 두 번 때리는 공격의 `WeaponTrace`를 지키기 위해서입니다. 0.8초의 `타격`을 0.9초로 옮기려면 `{"time":0.9,"name":"타격","replace":true}`로 부릅니다. 그 이름의 다른 마커도 함께 지워집니다.

## 커브와 레이어를 묶어서 고치기

- `edit_curves {"kind":"interpolation","mode":"step","bones":[0],"times":[0.2]}`는 60fps의 12프레임에서 시작하는 구간을 계단으로 바꿉니다. 키가 있는 시각을 초로 지정합니다.
- `edit_curves {"kind":"tangent","mode":"flat","all_layers":true}`는 바탕과 모든 일반 레이어의 기울기를 평평하게 합니다. `kind`를 `ease`, `mode`를 `ease_in`으로 바꾸면 천천히 출발하도록 설정합니다. 직접 지정한 탄젠트가 있으면 이징보다 우선합니다.
- `isolate_items {"group":"layers","action":"solo","index":0}`로 첫 레이어만 켜고 `action`을 `bypass`로 바꿔 모두 끈 뒤 `restore`로 원복합니다. 제약은 `group`에 `constraints`를 씁니다. 복원이 안 되면 같은 작업실과 클립, 같은 묶음인지 확인하세요.

## 프로젝트 원본과 구버전용 사본 저장하기

작업을 이어 갈 파일은 `save_project {"path":"D:/Work/Knight.animproj.json"}`으로 저장합니다. 프로젝트 파일은 `.animproj.json` 또는 `.json`으로 끝나야 합니다. 모델·리그·소품 파일을 프로젝트 JSON의 저장 경로로 지정할 수 없습니다.

창에서 리그를 함께 기록할 때는 저장 대상 프로젝트가 이미 참조하는 동반 리그를 갱신할 수 있습니다. 같은 경로에 사본·호환본을 다시 쓰거나 자동 저장본을 복구할 때도 적용됩니다. `Knight.json`과 `Knight.animproj.json`이 `Knight.rig.glb`를 공유하면 그 리그는 덮어쓰지 않습니다. 소품과 다른 프로젝트의 리그, 첫 저장이나 사본 저장 때 열린 원본 모델도 보호합니다. 기본 경로가 겹치면 `Knight.animproj.json.rig.glb`를 확인하고, 이 이름도 쓸 수 없으면 저장을 거절합니다. 정션으로 연결된 같은 프로젝트 경로도 원본으로 봅니다.

`open_project`의 `warning`에 `stacks[0].base.x_future`처럼 보존할 수 없는 내부 확장 필드가 나오면 원본 덮어쓰기가 차단됩니다. 사본을 저장하거나 작업실을 복제해도 원본 보호는 유지됩니다. 경고에는 경로를 최대 6개까지 표시하고 나머지는 개수로 알립니다. `save_project {"path":"D:/Work/Knight_copy.json"}`으로 다른 파일에 저장하고 `compatibility_warning`에서 빠진 경로를 확인하세요. 호환 사본에서는 `dropped_metadata`에 나옵니다. 일반 저장은 프로젝트·소품·스택·레이어 바로 아래에 보존된 확장 필드를 유지합니다.

동작 품질 도구로 만든 관리 레이어가 있으면 1.6.0 이하에서 다시 저장할 때 보정 종류와 설정이 사라질 수 있습니다. 일반 저장 응답에 `compatibility_warning`이 있는지 확인하세요.

1. 위와 같이 원본을 먼저 저장합니다.
2. `save_project {"path":"D:/Work/Knight_old.animproj.json","legacy_compatible":true}`로 사본을 만듭니다. 현재 열린 프로젝트와 같은 경로는 거부됩니다.
3. 응답의 `dropped_metadata`에서 사본에서 빠진 항목을 확인합니다. 예를 들어 `managed_quality`와 `managed_quality_params`가 빠지면 레이어 키는 남지만 보정 종류와 설정을 불러와 다시 조절할 수 없습니다. 확장 필드도 빠질 수 있습니다. 손실이 있으면 `warning`에 건수가 표시됩니다.
4. 구버전에는 사본만 전달하세요. 현재 작업 파일은 원본 그대로입니다.

## 창 없이 클립 편집을 되돌리기

창 없는 MCP에서도 `undo {}`로 한 단계 되돌리고 `redo {}`로 다시 적용합니다. `select_clip`은 편집 대상을 고르며 별도 편집 단계가 생기지 않습니다. 이름 변경·복제·삭제는 각각 한 단계입니다.

1. 클립이 하나뿐이고 이름이 `Idle`일 때 `select_clip {"index":0}`으로 고릅니다. 번호는 0부터 시작합니다.
2. `rename_clip {"name":"Ready"}`를 부르고 `undo {}`를 보내면 이름은 다시 `Idle`입니다.
3. `select_clip {"index":0}`으로 다시 고르고 `rename_clip {"name":"Idle"}`을 보내도 실제로 바뀐 것이 없으므로 다시 실행할 기록이 남습니다. `redo {}`를 보내면 `Ready`가 됩니다.
4. `duplicate_clip {"index":0,"name":"Test"}`로 복제하면 1번이 선택됩니다. `undo {}`로 복제본을 없애고 `redo {}`로 복원합니다.
5. `delete_clip {"index":1}`로 복제본을 지운 뒤 `undo {}`로 클립과 연결된 소품 키를 함께 복원합니다. `redo {}`로 다시 지울 수 있습니다. 삭제하면 뒤 번호가 당겨지므로 `get_scene_info {}`에서 목록과 선택 번호를 확인하세요.

되돌린 뒤 같은 이름과 시각의 마커를 다시 추가해도 내용이 같으면 다시 실행할 수 있습니다. 새 편집으로 실제 내용이 바뀌면 이전에 되돌린 작업의 다시 실행 기록은 사라집니다.

## 할 수 있는 일

AI가 쓰는 명령은 145개입니다. 이름을 외울 필요는 없고 하고 싶은 일을 말하면 됩니다. 동작을 처음부터 만들거나 시안 둘을 비교할 때는 F1의 **AI 동작 시안** 또는 `animation_guide {"topic":"review"}`에서 실행 예시를 볼 수 있습니다.

| 묶음 | 시킬 수 있는 일 | 주요 명령 |
|------|------|------|
| 커브 일괄 적용과 단독 보기 | 선택한 본·시각·레이어에 적용, 레이어·제약 켜짐 상태 비교 | `edit_curves`, `isolate_items` |
| 작업실 | 목록 확인, 복제, 클립 가져오기, 닫기 | `list_rooms`, `create_room`, `merge_room_clips`, `close_room` |
| 파일과 내보내기 | 모델·동작·프로젝트 열기, 저장, IK 리타겟, GLB·FBX·BVH·OpenUSD·일괄 내보내기, 노티파이 | `load_model`, `load_anim`, `retarget_anim`, `export_glb`, `export_fbx`, `export_bvh`, `export_usda`, `batch_export`, `export_notifies` |
| 제작 의도와 내보내기 검사 | 동작을 만들기 전에 목적과 타격을 제출하고, 뜻에 맞는 검사를 한 번에 돌려 통과한 클립만 내보내기. 양손 동시 타격, 피해 없는 돌진 반복, 멈춘 자세, 부속만 움직이는 동작, 다리 없는 몬스터도 됩니다([양식과 합격선](내보내기검사.md)) | `submit_production_intent`, `run_production_checks`, `get_production_status` |
| 클립 | 고르기, 복제, 이름 바꾸기, 지우기, 자르기, 잇기, 구간 복사 | `select_clip`, `duplicate_clip`, `rename_clip`, `delete_clip`, `trim_clip`, `stitch_clips`, `copy_range` |
| 포즈와 커브 | 본 움직이기, 점 표시(주요 관절 지정), IK, 좌우 뒤집기, 손가락 그립, 체인 커브, 키 이징, 역경직, 체인 오프셋, 과장·완화 | `set_bone_pose`, `set_main_joint`, `get_main_joints`, `solve_ik`, `apply_finger_grip`, `apply_chain_curve`, `set_key_ease`, `apply_hitstop`, `offset_chain_keys`, `push_pull_pose` |
| 성긴 키 동작 | 골든 키 속도 맞추기, 키 기울기, 정해진 구간만 발·손 고정, 본마다 시간차, 움직임 수치로 재기 | `fit_speed_bezier`, `set_key_tangent`, `get_key_tangent`, `set_key_ease`, `add_constraint`, `offset_chain_keys`, `analyze_dynamics` |
| 자동 보정 | 활성 클립의 보정 설정과 결과 확인 | `set_auto_fix`, `get_auto_fix` |
| 컨스트레인트와 레이어 | 실시간 IK·풋롤·시선·공간전환 컨스트레인트, 레이어 추가·고르기·세기·합치기 | `add_constraint`, `list_constraints`, `bake_constraints`, `add_layer`, `select_layer`, `set_layer_weight`, `bake_layers` |
| 표정과 음성 | 모프 타겟 조회·키 찍기, 자동 눈 깜빡임, WAV 자동 립싱크 | `list_morphs`, `set_morph`, `auto_blink`, `auto_lipsync` |
| 다듬기와 물리 | 발 붙이기, 바닥 맞추기, 루프, 자동 트위스트, 스프링 물리, 전신 AutoPhysics | `auto_foot_lock`, `make_seamless_loop`, `extract_root_motion`, `bake_auto_twist`, `bake_spring_physics`, `bake_auto_physics` |
| AI 제작과 검사 | 공격 합성·다듬기, 선택한 본과 소품의 구간 비교, 장르별 채점, 스타일 전이, 스마트 인비트윈, 신체 한계 검사 | `compose_motion`, `refine_motion`, `review_motion`, `score_motion`, `score_genre`, `apply_style_transfer`, `smart_inbetween`, `check_body_limits` |
| 걸음과 자세 순서 | 걷기·달리기 반복 클립 만들기(사람·네발), 한 자세로 새 클립 만들기, 바닥 아래로 못 내려가게 막기 | `make_gait`, `new_clip`, `keep_above_floor` |
| 상체 | 한 자세 잡기, 상체 진단, 보정 레이어 만들기 | `pose_upper_body`, `analyze_upper_body`, `polish_upper_body` |
| 두 손 무기 | 무기를 쥐지 않은 손이 자루를 따라 잡게 하기 | `hold_with_both_hands` |
| 소품 | 위치와 크기, 내부 본 조회와 자세, 클립별 키 | `set_prop_transform`, `get_prop_bones`, `set_prop_bone_pose` |
| 그 밖에 | 소품 붙이기, 프리셋, 점·구간 마커, 화면 찍기(멈춘 그림, 움직이는 GIF), 되돌리기, 일괄 호출 | `attach_prop`, `apply_anim_preset`, `add_marker`, `list_markers`, `capture_viewport`, `undo`, `batch` |

앱에서는 되지만 AI는 못 하는 일도 있습니다. 관절 놓기와 가중치 칠하기 같은 **리그** 탭의 일은 직접 해야 합니다.

### AI가 일하는 순서

1. 모델과 동작을 엽니다.
2. 만드는 법 안내(`animation_guide`)를 읽습니다.
3. 무기가 있으면 붙이고, 새 클립에서 왜 만드는 동작인지 제작 의도를 제출합니다(`submit_production_intent`). 제출한 뒤에 만든 동작만 내보낼 수 있습니다.
4. 동작을 만들거나 고칩니다.
5. 여러 시간의 그림을 찍어 눈으로 확인합니다.
6. 의도에 맞는 검사를 모두 통과할 때까지 고쳐 다시 만듭니다(`run_production_checks`).
7. 저장하거나 내보냅니다. 통과하지 못한 클립은 내보내지지 않습니다. `batch`에 내보내기를 여러 개 넣으면 모두 성공했을 때만 파일이 생깁니다.

### 따라 하기: 새 공격 맡기기

1. 캐릭터와 기본 자세 클립을 열고 무기를 손에 붙입니다.
2. AI에게 **누가, 왜, 무엇을** 하는지 말합니다. "키 2m의 무거운 기사가 앞 1.8m에 있는 적을 오른쪽에서 왼쪽으로 크게 베어. 준비는 느리고 타격은 빠르게, 전체 1.4초. 끝나면 처음 자세로 돌아와."
3. 만든 클립을 1.00x로 재생합니다.
4. 고칠 점을 프레임과 함께 말합니다. "타격이 22프레임인데 18프레임으로 당기고, 발을 더 크게 내디뎌 줘."
5. 오른쪽 **검수** 탭에서 AI가 본 것과 같은 판정을 직접 확인합니다.

### 잘 안 될 때

- **AI가 잘됐다고 하는데 어색합니다.** AI는 멈춘 그림으로 확인하므로 빠르기의 어색함을 놓칠 때가 있습니다. 항상 1.00x로 직접 재생해 보고, 어느 프레임이 어떻게 이상한지 말해 주세요.
- **고칠수록 나빠집니다.** 마음에 들었던 클립을 복제해 두고 "복제본에서 고쳐 줘"라고 하세요. 언제든 원래 것으로 돌아갈 수 있습니다.
- **내보낸 파일에 다른 클립도 들어 있습니다.** "`Knight_Walk` 클립만 내보내 줘"처럼 클립 이름을 말하세요.

## 자동 보정 설정과 조회

모델을 열고 고칠 클립을 활성화합니다. `get_auto_fix`는 인자 없이 현재 설정(`config`)과 보정 레이어 존재 여부(`layer_present`)를 돌려줍니다. `set_auto_fix`는 지정한 값만 바꿉니다. 설정은 클립별로 프로젝트에 저장됩니다.

예를 들어 15프레임에서 양손으로 칼을 잡을 때는 `set_auto_fix`에 `{"enabled":true,"fix_self_collision":false}`를 줍니다. `enabled`를 직접 켜면 `get_auto_fix`의 `config.expert_enabled`가 참이 되어 전문가 창에서도 다음 편집 때 계산합니다. 일반 모드에서 켠 보정은 전문가 창에서 일시정지됩니다. 창 없이 작업하면 기존처럼 `enabled`를 따릅니다.

| `set_auto_fix` 인자 | 형식과 처음 값 | 하는 일 |
|---|---|---|
| `enabled` | 불리언 `false` | 켜면 보정을 다시 계산하고 이후 MCP 편집에도 반영합니다. 끄면 자동 보정 레이어를 제거합니다. |
| `fix_flips` | 불리언 `true` | 갑자기 한 바퀴 도는 회전을 고칩니다. |
| `fix_floor` | 불리언 `true` | 바닥 아래로 내려간 몸을 올립니다. |
| `fix_foot_slide` | 불리언 `true` | 바닥에 닿은 발이 밀리지 않게 합니다. |
| `fix_self_collision` | 불리언 `false` | 충돌 캡슐을 이용해 몸이 겹친 곳을 고칩니다. |
| `floor_y` | 숫자 `0` | 바닥의 Y 높이입니다. 단위는 m입니다. |
| `detach` | 불리언, 생략 시 분리 안 함 | `true`면 보정 결과를 편집용 일반 레이어로 분리하고 자동 계산을 끕니다. |

### 따라 하기

12~18프레임에 발이 밀리고 바닥 높이가 5cm인 클립에서 아래 호출을 한 줄씩 실행합니다. 먼저 설정을 조회한 뒤 바닥과 발 보정만 켜고 다시 조회합니다.

```json
{"name":"get_auto_fix","arguments":{}}
{"name":"set_auto_fix","arguments":{"enabled":true,"fix_flips":false,"fix_floor":true,"fix_foot_slide":true,"fix_self_collision":false,"floor_y":0.05}}
{"name":"get_auto_fix","arguments":{}}
```

두 번째 호출의 `config`에는 적용한 설정이, `summary`에는 한글 요약이 나옵니다. `report`에서 `flips_fixed`는 회전 튐 횟수, `floor_frames_fixed`와 `self_collision_frames_fixed`는 각각 바닥과 몸을 고친 프레임 수, `foot_plants_fixed`는 발을 고정한 구간 수입니다. `changed_bones`는 바뀐 본 수, `elapsed_ms`는 계산 시간(밀리초), `skipped`는 건너뛴 항목입니다. `layer_present`가 `false`여도 `config.enabled`가 `true`일 수 있습니다. 고칠 곳이 없거나 발을 찾지 못했는지 확인하세요.

결과를 남겨 직접 고칠 때만 다음 호출을 합니다. 이때는 `detached`(실제로 분리했는지)와 `config`만 반환합니다.

```json
{"name":"set_auto_fix","arguments":{"detach":true}}
```

보정 전 동작으로 돌아가려면 분리하기 전에 `set_auto_fix`에 `{"enabled":false}`를 보냅니다. **활성 클립이 없습니다.** 오류가 나면 동작을 먼저 고릅니다.

## 무기 날 지정과 베기 확인

```json
{"name":"attach_prop","arguments":{"bone":"hand_r","builtin":"sword","blade_edge":[1,0,0],"double_edged":true}}
```

1. `blade_edge`는 무기 로컬 방향입니다. `"+x"`처럼 부호 있는 축도 됩니다. `double_edged`를 false로 주면 외날입니다. 생략 시 단면에서 추정합니다. `get_scene_info`의 `props`와 `compose_motion`의 `report.start_pose`에서 `blade_edge_local`(무기), `blade_edge`(손), `grip_edge_side`(바깥은 `outer`, 안쪽은 `inner`, 손가락 본이 없으면 `unknown`)를 확인하세요.
2. 0.90초에 정베기를 하려면 계획의 `cut_edge`를 `outer`로, 양날의 반대날로 역베기를 하려면 `inner`로 둡니다. 기본 `auto`는 양날이면 편한 날을 씁니다. 외날은 `inner`를 지정해도 앞날만 허용하며 칼등 경고가 나옵니다.
3. `report.weapon_double_edged`, `report.cut_edge_used`, `report.edge_off_deg`를 확인합니다. `review_intent`에도 같은 `target`과 `cut_edge`를 주고 칼날 항목과 `numbers.cut_edge_used`를 봅니다. `flat`은 옆면, `back_spine`은 칼등입니다. 지정한 날과 120° 넘게 어긋나면 파지와 진행 방향을 확인하세요.
4. 가운데를 잡는 장대나 총처럼 때리거나 쏘는 끝을 추정하기 어려운 무기는 `attach_prop`이나 `set_prop_transform`에 `"tip_end":"+y"`와 `"grip_range":[-0.25,0.25]`(긴 축에서 잡는 구간, m)를 줍니다. 자세한 예는 [제작 의도와 내보내기 검사](내보내기검사.md)에 있습니다.

## 공격의 발·손 동기화와 운동사슬 확인

사람형 공격을 활성화하고 `review_intent`로 합성된 움직임을 읽습니다. 적을 생략하면 무기 끝이 가장 빠른 시각을 타격으로 봅니다. 무기가 없으면 오른손을 사용합니다.

```json
{ "name": "review_intent", "arguments": { "target": { "distance": 1.5, "angle": 0, "height": [0.9, 1.5] }, "weapon_end": "tip" } }
```

| `timing` 안의 항목 | 읽고 고치는 방법 |
|---|---|
| `launch_sync` | `signed_ms`는 발 이륙 시각에서 손 출발 시각을 뺀 값입니다. +100ms라면 `steps`의 `lift`를 0.10초 앞당깁니다. `delta_frames_30fps`의 3은 60fps에서 6프레임입니다. |
| `plant_sync` | `strike_plant.matched_event`는 타격, 무기 끝 최고속, 최대 뻗기 중 착지와 가장 가까운 순간입니다. `windup_stop_plant`와 `follow_stop_plant`는 감기와 여운의 정지를 봅니다. `no_step`이면 비교할 걸음이 없습니다. |
| `kinetic_chain` | `ordered`가 false면 `inversions`와 `fix`에 따라 골반 → 가슴 → 손 → 무기 끝 순으로 가속 키를 조정합니다. 17ms 이내 차이는 허용합니다. |
| `support_balance` | `on_lead_foot_pct`는 앞발 쪽 무게중심 비율, `stance_width_m`는 양발 수평 거리입니다. `offhand_counterbalance`는 두 손이 반대로 움직이는지 보여 줍니다. 양손 무기에서는 자루 접촉을 우선합니다. |

`compose_motion`의 `plan`에 `target`과 `strike`를 넣으면 `intent.timing.plan_check`에서 계획한 `planned_steps`와 조정할 `notes`를 볼 수 있습니다. 예를 들어 감기 끝 0.50초에 왼발을 디디고 손 출발 0.65초에 오른발을 떼어 타격 0.90초에 디딥니다. 합성 후 실측값도 ±50ms 이내인지 확인하세요. 전진 낙하 관성 타격만 +100ms까지 허용합니다. 계획 대조는 기존 `report.warnings`와 분리되며 단독 `review_intent`에는 계획이 없습니다.

## 성긴 키로 공격 만들기

### 무엇을 하나

48프레임짜리 공격을 매 프레임이 아니라 **골든 포즈**(동작의 뼈대가 되는 큰 자세) 6~8개만 키로 찍어 만듭니다. 키가 적어서 사람이 나중에 고치기 쉽습니다. 대신 키 사이의 빠르기, 디딘 발, 부위별 시간차를 따로 정해야 하는데, 아래 명령이 그 일을 합니다.

| 명령 | 하는 일 | 주요 인자 |
|------|------|------|
| `fit_speed_bezier` | 골든 키를 지날 때의 속도(m/s)를 정하면 그 사이 이징을 계산해 넣음 | `bone`(잴 본 또는 무기 끝 `prop_tip`), `points`(`[{time, speed}]`), `target_bones`(생략하면 두 시각에 키가 있는 모든 본), `max_slope`(처음 3) |
| `set_key_ease` | 키 하나의 이징을 정하거나 `clear: true`로 지움 | `bones`, `time` 또는 `start_time`/`end_time`, `preset`, `bezier`, `clear` |
| `set_key_tangent` | 키를 지나는 기울기를 채널별로 정함 | `mode`(`auto`, `flat`, `linear`, `step`, `aligned`, `free`), `channels`(`tx`~`tz`, `rx`~`rz`, `sx`~`sz`), `in_tangent`, `out_tangent`. 단위는 위치 m/초, 회전 도/초 |
| `get_key_tangent` | 키에 넣어 둔 기울기와 이징을 읽음 | `bone`, `time`. 둘 다 생략하면 손댄 키만 |
| `add_constraint` | 발·손 고정을 정해진 구간에만 켬 | `start_time`, `end_time`, `blend_frames`(켜지고 꺼지는 프레임 수. 처음 값은 1/30초라 30FPS면 1, 60FPS면 2), `pole_world`(무릎·팔꿈치가 향할 점), `auto_pole`. `pole_world`를 안 주면 구간 내내 무릎이 원래 동작의 방향을 따라감 |
| `offset_chain_keys` | 본마다 키 시각을 앞뒤로 밂 | `bone_offsets`(`{"본 이름": 프레임}`). 음수는 먼저, 양수는 나중 |
| `bake_auto_twist` | 손목의 비틀림을 팔뚝 보조 본(트위스트 본)에 나눠 모든 키 시각에 구움 | `bones`(구울 트위스트 본. 생략하면 전부). 레이어를 골라 두었어도 손이 돌아간 정도는 전체를 합친 자세에서 읽음 |
| `analyze_dynamics` | 활성 클립의 속도와 자세를 숫자로 잼. 아무것도 바꾸지 않음 | `strike_bone`(본 또는 `prop_tip`), `reference_clip`(서 있는 클립) |

### 따라 하기: 내디디며 베기 다듬기

30FPS, 48프레임 클립입니다. 골든 키는 0(준비), 12(당김), 18(당김 끝), 21(타격 직전), 24(타격), 28(팔로우), 48(복귀)프레임에 있고 무기는 손에 붙어 있습니다.

1. `list_keys`로 키 시각을 확인합니다. 아래 `time`에는 그 값을 그대로 넣습니다.
2. 무기 끝이 타격 직전에 가장 빠르도록 속도를 정합니다. 21프레임에서 9m/s, 24프레임에서 1.5m/s입니다.

```json
{ "name": "fit_speed_bezier", "arguments": { "bone": "prop_tip", "points": [
  { "time": 0.0, "speed": 0 }, { "time": 0.4, "speed": 0.6 }, { "time": 0.6, "speed": 2 },
  { "time": 0.7, "speed": 9 }, { "time": 0.8, "speed": 1.5 }, { "time": 0.9333, "speed": 0.5 }, { "time": 1.6, "speed": 0 } ] } }
```

3. 답의 `segments`에서 구간마다 `start_speed`와 `end_speed`를 봅니다. 시킨 값이 아니라 **실제로 나온 속도**입니다. 이 예의 18~21프레임 구간은 2→9를 시켰고 1.84→9.48이 나왔습니다. 두 값은 구간 평균으로 계산하므로 20~30%쯤 어긋날 수 있습니다.
4. 디딘 오른발을 24프레임부터 끝까지 묶습니다. 21프레임에서 24프레임까지 서서히 켜집니다.

```json
{ "name": "add_constraint", "arguments": { "kind": "ik_target", "bone": "foot_r", "start_time": 0.8, "end_time": 1.6, "blend_frames": 3, "lock_rotation": true } }
```

5. 골반이 손보다 먼저 나가게 합니다. 골반은 1.5프레임, 척추는 1프레임 앞당기고 손은 그대로입니다. 1.5처럼 소수로 밀면 키가 프레임 사이에 놓입니다. 바로 옆 프레임에 다른 키가 있는 동작이면 정수를 쓰세요.

```json
{ "name": "offset_chain_keys", "arguments": { "bone_offsets": { "pelvis": -1.5, "spine_01": -1.0 }, "start_time": 0.5, "end_time": 0.95 } }
```

6. 숫자로 확인합니다. `Stand`는 서 있는 기본 자세 클립입니다.

```json
{ "name": "analyze_dynamics", "arguments": { "strike_bone": "prop_tip", "reference_clip": "Stand" } }
```

7. `capture_viewport`에 `"silhouette": true`와 `"times": [0.6, 0.7, 0.8]`을 주어 밝은 바탕의 검은 윤곽으로 자세가 읽히는지 봅니다.
8. 마음에 들면 `bake_constraints`로 고정을 굳힙니다. 고정한 다리 본에만 키가 생기고 팔과 무기는 그대로입니다.

순서를 지키세요. 키 시각을 미는 5번을 먼저 하면 본마다 키 시각이 달라져 2번이 그 본을 건너뜁니다. 8번 뒤에는 새 레이어가 골라져 있으므로, 원래 키를 고치려면 `select_layer`에 `"layer": "base"`를 줍니다(아래 "레이어 고르기").

### `analyze_dynamics` 답 읽기

`_h`는 선 골반 높이로 나눈 값이라 키가 다른 캐릭터끼리 견줄 수 있습니다. `_hs`는 1초에 골반 높이의 몇 배를 가는지입니다. 잴 본이 없으면 `null`입니다.

| 항목 | 뜻 |
|------|------|
| `standing_pelvis_h` | 선 골반 높이(m) |
| `strike_rel_peak_hs`, `strike_world_peak_hs` | 때리는 본의 최고 속도. 앞은 골반에서 본 속도, 뒤는 바닥에서 본 속도 |
| `strike_peak_frame`, `pelvis_peak_frame` | 때리는 본과 골반이 가장 빠른 프레임 |
| `pelvis_lead_frames` | 골반이 몇 프레임(30FPS 기준, 60FPS 클립도 같음) 먼저 가장 빨라지는지. 음수면 손이 먼저라 팔로만 때리는 느낌 |
| `accel_1f_ratio` | 최고 속도 직전 1/30초 사이에 몇 배 빨라지는지. 크면 갑자기 튐 |
| `pelvis_advance_h`, `pelvis_drop_pct` | 타격까지 골반이 앞으로 간 거리, 가장 낮아진 정도(%) |
| `stance_width_hit_h` | 타격 때 두 발 사이 거리 |
| `follow_hold_frames` | 때린 자세가 몇 프레임(30FPS 기준) 남아 있는지. 15면 0.5초 |
| `ball_min_y_m` | 발볼의 가장 낮은 높이(m). 바닥 뚫림 확인용 |
| `body_keys_median`, `body_key_density_pct` | 몸 본 하나의 키 수(가운데 값), 전체 프레임 대비 비율 |
| `layer_keys_max`, `constraint_target_keys_max` | 레이어의 본 하나, 고정의 목표점 하나에 든 키의 최대 수. `body_keys_median`이 10이어도 여기가 61이면 키가 숨어 있는 것 |
| `isolated_spikes`, `isolated_spikes_count` | 한 프레임만 튀는 곳(앞의 8개)과 그 수 |
| `subframe_spikes`, `subframe_spikes_count` | 모든 본을 0.5프레임 간격으로 보아 튀었다 돌아오는 곳(심한 순 8개)과 그 수. `frame_f32`가 24.5면 24와 25프레임 사이. `value`는 위치면 cm, 회전이면 도. 망토와 손가락도 봄 |
| `one_way_snaps`, `one_way_snaps_count` | 몸의 본이 한 프레임에 다른 자리로 옮겨 가 **그대로 머문** 곳(큰 순 8개)과 그 수. `frame`은 옮겨 간 첫 프레임, `step_cm`은 그 거리, `prev_cm`·`next_cm`은 바로 앞뒤 프레임의 거리. 30FPS에서 골반 높이의 8%(약 10cm)보다 크고 앞뒤의 3.5배 이상이면 셈. 때리는 본과 거기 달린 본은 뺌 |
| `wrist_roll_warnings` | 손이 아래팔을 축으로 기본 자세에서 너무 돌아간 곳(8개까지). `kind`가 `excessive_roll`이면 75도를 넘은 가장 심한 프레임 하나, `large_roll_span`이면 클립 안에서 가장 큰 각도와 작은 각도의 차이가 110도를 넘음, `fast_roll_step`이면 앞 프레임에서 28도(30FPS 기준, 60FPS면 14도) 넘게 돎. `deg`는 그 각도 |
| `euler_flip_warnings` | `set_key_tangent`로 회전 기울기를 준 두 키 사이에서, 본이 두 자세를 잇는 가장 짧은 길에서 20도 넘게 벗어난 곳(심한 순 8개). 손이 빙글 돌아 보임. 일부러 크게 지나치게 한 회전도 걸림 |
| `twist_order_warnings` | 팔뚝의 트위스트 본이 비틀림을 잘못 나눈 곳(심한 순 8개). `opposite_sign`은 손(`driver_deg`)이 20도 넘게 도는데 보조 본(`twist_deg`)은 반대로 5도 넘게 돎, `inverted_order`는 팔꿈치 쪽 보조 본이 손목 쪽보다 10도 넘게 더 돎 |
| `pre_hit_speed_dips` | 타격 직전 3프레임 안에서 속도가 앞 프레임의 75% 밑으로 떨어진 곳. `prev_ms`에서 `curr_ms`(m/s)로 멈칫함 |
| `ball_ground_slip_cm` | 땅에 닿은 발볼이 1/30초 사이에 가장 많이 밀린 거리(cm). `reference_clip` 자세의 발볼 높이보다 1cm 넘게 뜨면 세지 않음 |

### 따라 하기: 30FPS에서 안 보이는 튐 잡기

기사의 방패 치기 클립이 그림으로는 멀쩡한데 게임(60FPS)에서 손이 번쩍입니다.

1. `analyze_dynamics`에 `"strike_bone": "hand_l"`, `"reference_clip": "Stand"`를 줍니다.
2. 답의 `subframe_spikes`에 `{"bone": "hand_r", "frame_f32": 24.5, "kind": "position", "value": 13.26}`이 있습니다. 24와 25프레임 사이에서 오른손이 13cm 나갔다 돌아온다는 뜻입니다.
3. `list_keys`로 `hand_r`, 그 위의 팔 본, 골반의 키를 봅니다. 팔에는 24프레임과 25프레임에 키가 붙어 있고, 골반 키는 23.5와 24.5프레임에 있습니다. 팔과 몸이 반 프레임씩 엇갈려 달려서 튀는 것입니다.
4. 붙은 두 키 중 뒤의 것을 팔 본에서 지웁니다.

```json
{ "name": "delete_keys", "arguments": { "bones": ["clavicle_r", "upperarm_r", "lowerarm_r", "hand_r"], "time": 0.83333 } }
```

5. 다시 재면 `subframe_spikes_count`가 7에서 0이 됩니다. 앞의 24프레임 키를 지우면 오히려 19로 늘어나므로, 지운 뒤에는 꼭 다시 잽니다.

### 따라 하기: 꼬인 손목 찾아 고치기

`wrist_roll_warnings`, `euler_flip_warnings`, `twist_order_warnings`가 **모두 빈 목록이어야 합격**입니다. 창 기사 클립에서 창을 앞으로 겨누는 순간 팔뚝이 빨래처럼 꼬여 보입니다.

1. `analyze_dynamics`에 `"strike_bone": "prop_tip"`을 줍니다.
2. 답의 `wrist_roll_warnings`에 `{"bone": "hand_r", "kind": "large_roll_span", "frame": 60, "deg": 160.0}`이 있습니다. 클립 안에서 오른손이 아래팔 둘레로 160도 뒤집힌다는 뜻입니다. 사람 손목이 따라갈 수 없는 각도입니다.
3. `upperarm_r`과 `lowerarm_r`을 `set_bone_pose`로 돌려 손등이 향할 쪽을 먼저 맞춥니다. 그다음 `hand_r`을 기본 자세 쪽으로 되돌립니다. 손의 비틀림은 ±45도 안에 둡니다.
4. 팔뚝 보조 본에 비틀림을 다시 나눕니다. 오른팔만 하려면 본을 고릅니다.

```json
{ "name": "bake_auto_twist", "arguments": { "bones": ["lowerarm_twist_01_r", "lowerarm_twist_02_r"] } }
```

5. 다시 재서 세 목록이 비었는지 봅니다. 손이 60도 돌았다면 손목 쪽 보조 본은 약 40도, 팔꿈치 쪽은 약 20도입니다. 비율은 본의 이름이 아니라 팔뚝에서 놓인 자리로 정합니다.

`excessive_roll`이 0프레임부터 나오면 시작 자세가 이미 비틀려 있는 것입니다. 대기 클립(`Stand`)을 재 보고, 거기서도 나오면 대기 자세의 손목부터 고칩니다.

### 따라 하기: 고정이 풀릴 때 순간 이동하는 발 잡기

창 기사의 30FPS 공격 클립에서 오른발을 0.8~1.3333초(24~40프레임) 동안 `blend_frames: 1`로 묶었는데, 풀리는 순간 발이 딴 자리로 옮겨 갑니다. 갔다가 돌아오지 않으므로 `subframe_spikes`는 0입니다.

1. `analyze_dynamics`에 `"strike_bone": "prop_tip"`, `"reference_clip": "Stand"`를 줍니다.
2. 답의 `one_way_snaps`에 `{"bone": "foot_r", "frame": 41, "step_cm": 32.475, "prev_cm": 0.2033, "next_cm": 0.0}`이 있습니다. 40프레임까지 묶여 있던 발이 41프레임에 32.5cm 옮겨 가 그대로 있다는 뜻입니다. 묶은 자리와 원래 동작의 발 자리가 그만큼 떨어져 있는 것입니다.
3. `remove_constraint`로 그 고정을 지우고 `blend_frames`를 4로 다시 겁니다.

```json
{ "name": "add_constraint", "arguments": { "kind": "ik_target", "bone": "foot_r", "start_time": 0.8, "end_time": 1.3333, "blend_frames": 4, "lock_rotation": true } }
```

4. 다시 재면 `one_way_snaps_count`가 3에서 0이 됩니다. 그래도 미끄러져 보이면 발이 떨어지기 시작하는 프레임에서 `end_time`을 끝내거나, 원래 키의 발 자리를 고칩니다.

**두 프레임에 나뉘어 옮겨 가면 안 잡힙니다.** 예를 들어 2 → 17 → 12 → 4cm는 바로 다음 프레임도 크게 움직여서 세지 않습니다. 0건이어도 고정이 켜지고 꺼지는 프레임은 `sample_bone_curve`나 그림으로 한 번 더 보세요. 구간 **안에서** 무릎이나 발목이 옆으로 돌아가면 `list_constraints`에서 `pole_keys`를 봅니다. 점이 하나 있으면 그 점만 보는 것이니, 지우고 `pole_world` 없이 다시 겁니다.

### 잘 안 될 때

- **`skipped`에 본이 나옵니다.** 그 본은 `points`의 두 시각에 이어진 키가 없거나, 채널별 기울기를 넣어 두었습니다. 앞의 것은 `list_keys`로 시각을 맞추고, 뒤의 것은 `set_key_tangent`에 `mode: "auto"`를 주어 지웁니다. 채널별 기울기는 이징보다 앞섭니다.
- **`pre_hit_speed_dips`에 느린 값이 나옵니다.** 1m/s 밑이면 준비 자세에서 일부러 멈춘 것일 수 있습니다. 4m/s 넘는 데서 뚝 떨어지면 멈칫하는 것이니 그 프레임의 키를 지우거나 속도를 올리세요.
- **걷기에서 `ball_ground_slip_cm`가 큽니다.** 제자리에서 걷는 클립은 디딘 발이 뒤로 가는 것이 맞습니다. 몸이 실제로 나아가는 클립과 공격에서만 보세요.
- **`capped`가 `true`입니다.** 그 구간의 거리가 짧아 시킨 속도를 못 냅니다. 구간 프레임을 줄이거나 자세 사이의 거리를 늘리세요. `max_slope`를 3보다 크게 하면 동작이 잠깐 거꾸로 갈 수 있습니다.
- **`euler_flip_warnings`가 나옵니다.** 그 본의 `rx`, `ry`, `rz` 기울기를 `set_key_tangent`의 `mode: "auto"`로 지웁니다. 두 자세가 120도 넘게 떨어져 있으면 중간에 키를 하나 더 찍습니다.
- **창에서 본 팔뚝과 내보낸 팔뚝이 다릅니다.** MCP는 창의 보기 설정을 따르지 않습니다. `export_fbx {"path":"D:/Work/arm.fbx","preset":"unreal","dqs_bake":true}` 또는 `batch_export {"out_dir":"D:/Work/out","format":"fbx_unity","anim_only":true,"dqs_bake":true}`로 내보내세요. 기본값은 false입니다. true이면 원본을 유지하고 내보낼 복사본에 비틀림과 두께 보정을 굽습니다. `volume_bones_per_clip`은 clips 순서대로 두께가 바뀐 본 수입니다. 0이면 보정 대상이나 늘릴 두께가 없으며 요청하지 않으면 빈 배열입니다. 자세한 조건은 파일 설명서의 기존 보조 본으로 FBX 두께 보정하기를 보세요.
- **고정한 발이 켜질 때 툭 튑니다.** `blend_frames`를 30FPS면 3~4, 60FPS면 6~8로 늘립니다. 구간이 클립의 처음이나 끝에 닿으면 그쪽은 처음부터 켜져 있습니다.
- **`bones`와 `frames_per_bone`을 줬더니 손가락이 모두 같은 만큼 늦습니다.** 몸에서 같은 깊이에 있는 본은 한 단계로 칩니다. 손가락마다 다르게 하려면 `bone_offsets`를 씁니다.

## 천과 머리카락 흔들기: `bake_spring_physics`

### 무엇을 하나

망토, 앞치마, 머리카락, 꼬리의 본을 용수철처럼 흔들어 새 덮어쓰기 레이어에 굽습니다. 물리 탭의 **1. 흔들림**과 같은 계산입니다. 값마다 무엇이 달라지는지는 설명서의 **물리 시뮬레이션**에 있습니다.

### 인자

모두 생략할 수 있습니다. 생략하면 아래 기본값을 씁니다.

| 인자 | 기본값 | 뜻 |
|------|------|------|
| `bones` | 창에서 고른 본 | 흔들 본 이름이나 번호. **넣은 본만** 흔들리므로 사슬의 본을 모두 넣습니다 |
| `stiffness`, `damping` | 18, 0.25 | 탄성, 잦아듦 |
| `tip_stiffness_scale` | 1 | 끝 본의 탄성을 첫 본의 몇 배로 할지 |
| `gravity_y`, `gravity_scale` | -9.81, 1 | 중력(m/s²)과 거기에 곱하는 값 |
| `wind_dir`, `wind_strength`, `wind_turbulence` | `[1,0,0]`, 0, 0.35 | 바람이 불어 가는 방향, 세기, 흐트러짐. 세기가 0이면 바람이 없습니다 |
| `use_colliders` | `true` | 몸의 충돌 캡슐 밖으로 밀어낼지 |
| `cloth_width_m` | 0 | 본 하나가 끄는 천의 좌우 폭(m). 0이면 본 중심만 검사합니다 |
| `floor_y` | 0 | 바닥 높이(m). **`null`을 주면** 바닥 막기를 끕니다 |
| `loop_warmup_passes` | 1 | 굽기 전에 미리 돌려 보는 횟수(0~8) |
| `seamless_loop` | `true` | 반복 동작의 끝을 처음에 맞춥니다. 클립 전체를 구울 때만 쓰입니다 |
| `start_time`, `end_time` | 0, 클립 끝 | 둘 중 하나라도 주면 그 구간에만 굽습니다 |
| `blend_sec` | 0.08 | 구간 양끝을 원본과 섞는 시간. 구간을 줬을 때만 쓰입니다 |
| `layer_name` | `Physics: Spring Chain` | 만들어질 레이어 이름 |

답은 `{"layer_index": 1, "layer_name": "Physics: Tabard", "keyed_frames": 61}` 모양입니다. 모르는 인자, 음수 폭, 빈 레이어 이름은 거절합니다. `undo` 한 번으로 되돌립니다.

### 따라 하기: 기사의 앞천이 허벅지를 뚫지 않게

무릎을 들며 치는 2초짜리 공격 클립이고, 앞천은 폭 30cm에 본이 한 줄입니다.

1. 굽습니다.

```json
{ "name": "bake_spring_physics", "arguments": {
  "bones": ["phys_tabard_f_01", "phys_tabard_f_02", "phys_tabard_f_03", "phys_tabard_f_04"],
  "stiffness": 900, "damping": 0.4, "tip_stiffness_scale": 0.6,
  "cloth_width_m": 0.30, "seamless_loop": false, "layer_name": "Physics: Tabard" } }
```

2. 무릎이 가장 높은 때와 그 앞뒤를 가까이 찍어 봅니다.

```json
{ "name": "capture_viewport", "arguments": {
  "path": "D:\\Work\\tabard.png", "times": [0.5, 0.7, 0.833, 1.0], "yaw_deg": 35, "focus": "calf_l", "focus_radius": 0.6 } }
```

3. 가장자리가 박히면 `undo`하고 `cloth_width_m`을 0.35로 올려 다시 굽습니다.

### 따라 하기: 뛰어내리는 동안만 망토 날리기

바닥이 없는 절벽에서 0.4~1.2초에 떨어진다면 바닥 막기를 끄고 그 구간에만 굽습니다.

```json
{ "name": "bake_spring_physics", "arguments": {
  "bones": ["cape_01", "cape_02", "cape_03"], "start_time": 0.4, "end_time": 1.2, "blend_sec": 0.15,
  "floor_y": null, "wind_dir": [0, 1, 0], "wind_strength": 12, "layer_name": "Physics: Fall Cape" } }
```

### 잘 안 될 때

- **`cloth_width_m`을 줬는데 똑같습니다.** `use_colliders`가 `false`이거나, 천이 닿는 곳에 충돌 캡슐이 없습니다. 물리 탭에서 캡슐을 직접 고친 프로젝트는 그 캡슐을 씁니다.
- **천이 클립 처음부터 몸에서 떠 있습니다.** 폭이 실제 천보다 넓습니다. 여러 줄 망토에는 한 줄이 맡은 폭만 넣습니다.
- **옆 치마가 이상하게 밀립니다.** 폭은 캐릭터의 좌우 방향으로만 잽니다. 골반 옆에 늘어진 천은 `cloth_width_m`을 0으로 두세요.
- **구간만 굽자 이음매가 튑니다.** `seamless_loop`는 클립 전체를 구울 때만 듣습니다. `blend_sec`을 0.15~0.3으로 늘립니다.

## 레이어 고르기

### 무엇을 하나

`list_keys`, `set_bone_pose`, `delete_keys` 같은 명령은 **지금 고른 레이어**의 키를 읽고 고칩니다. `bake_spring_physics`, `bake_constraints`, `add_layer`를 쓰면 새 레이어가 골라진 채로 남습니다. 원래 키로 돌아가거나 다른 레이어를 고칠 때 `select_layer`를 씁니다.

### 인자

| 인자 | 뜻 |
|------|------|
| `layer` | 레이어 번호(0부터), 이름, 또는 `"base"`. 생략하거나 `null`이어도 기본 클립 |

답은 `{"active_layer": 0, "layer_name": "망토"}` 모양입니다. 기본 클립이면 `active_layer`가 `null`, `layer_name`이 `"base"`입니다. 고르는 것만으로는 되돌리기 단계가 생기지 않고, 앞서 한 편집은 그대로 `undo`로 되돌릴 수 있습니다.

### 따라 하기: 망토를 굳힌 뒤 팔 키 고치기

1. `bake_spring_physics`로 망토를 굳힙니다. 답의 `layer_index`가 0입니다. 이때 `list_keys`를 부르면 망토 키만 나옵니다.
2. 기본 클립으로 돌아갑니다.

```json
{ "name": "select_layer", "arguments": { "layer": "base" } }
```

3. `list_keys`에 팔과 골반의 키가 다시 나옵니다. 0.8초의 `upperarm_r`을 `set_bone_pose`로 고칩니다.
4. 망토를 다시 손보려면 `{"layer": 0}`을 줍니다.

### 잘 안 될 때

- **"이름이 …인 레이어가 여러 개입니다"가 나옵니다.** 같은 물리를 두 번 굳히면 이름이 같습니다. 답에 적힌 번호로 고르세요. 번호는 `get_scene_info`의 `layers`에도 있습니다.
- **자동 보정 레이어가 안 골라집니다.** 다시 계산될 때마다 덮어써지므로 막아 두었습니다. 기본 클립이나 다른 레이어를 고치세요.
- **고쳤는데 화면이 그대로입니다.** 위의 덮어쓰기 레이어가 그 본을 가리고 있습니다. `set_layer_weight`에 `"enabled": false`를 주어 잠깐 끄고 봅니다.

## 관절별 한도 확인과 변경

1. 60fps 클립의 24프레임에서 `get_joint_limit {"bone":"upperarm_l"}`로 방향 이름과 현재 범위를 확인합니다. `axes` 앞 네 값은 `swing_deg`, 뒤 두 값은 `twist_deg` 순서입니다.
2. `set_joint_limit {"bone":"upperarm_l","twist_deg":30}`은 안쪽 돌림만 바꿉니다. `bend_deg`, `outside_deg`, `reverse_deg`, `inside_deg`, `twist_deg`, `reverse_twist_deg`를 각각 0~180도로 지정합니다. 어깨의 안쪽 모음은 40° 그대로입니다.
3. `set_joint_limit {"bone":"clavicle_l","outside_deg":10}`으로 쇄골 올리기를 10°로 제한하고 `set_bone_pose {"bone":"clavicle_l","time":0.4,"rotate_by_deg":[60,0,0],"apply_limits":true}`로 시험합니다. 로컬 X가 어느 방향인지는 모델마다 다릅니다.
4. `set_joint_limit {"bone":"clavicle_l","mode":"free"}`로 해당 본을 풀거나 `mode:"reset"`으로 기본값을 복원합니다. 설정 변경도 `undo`, `redo` 대상이고 프로젝트 저장 후 유지됩니다. 기존 키는 바꾸지 않습니다.
5. `check_body_limits {"show_limits":true}`에서 `missing_roles`와 직접 설정을 봅니다. 부분 리그는 인식 가능한 관절과 본의 로컬 축을 사용하며 전신 하중을 계산할 수 없습니다. 이미 초과한 자세를 교정할 때만 `apply_body_limits`를 호출합니다. 보정 레이어가 생기면 손과 발의 이동량도 확인합니다.

## 본 움직이기: 관절 제한과 `clamped`

### 무엇을 하나

`check_body_limits {"show_rig":true}`는 기본 보조 방향의 초과를 `rig`(P3 참고)로 표시합니다. 핵심 방향과 직접 지정한 방향은 한도보다 0.25° 넘게 벗어나면 `range`(P0)로 표시하고 `finalize_motion`을 차단합니다. 편집은 두 종류 모두 제한합니다. 예를 들어 `set_joint_limit {"bone":"neck_01","twist_deg":10,"reverse_twist_deg":10}`을 실행하고 `head`에도 같은 값을 지정합니다. `compose_motion {"plan":{"duration":1,"body_limits":true,"look":[[0,0,0],[0.5,120,0],[1,0,0]]}}`으로 30프레임에서 고개를 돌려 보세요. 목과 머리 각 본의 돌림이 10°에서 멈춥니다. `mode:"free"`로 푼 본은 합성할 때도 자유롭고 `mode:"reset"`으로 복원하면 기본 제한이 돌아옵니다. 허리도 같은 방식으로 설정합니다.

`set_bone_pose`로 본을 돌릴 때도 화면에서처럼 관절이 반대로 꺾이지 않게 막습니다. 사람형의 기본 제한은 무릎 굽힘 150°, 팔꿈치 굽힘 160°입니다. 두 관절 모두 반대로는 **5°**, 옆으로는 **25°**, 뼈 축을 따라서는 **30°**까지 움직입니다. IK로 움직일 때도 적용됩니다.

### 인자

| 이름 | 하는 일 |
|------|------|
| `apply_limits` | `true`면 관절 제한을 지킴. 안 주면 앱의 **관절 제한** 스위치를 따름(처음에는 켜짐). `false`면 막지 않음 |

### 응답의 `clamped`

막았을 때만 답에 `clamped` 배열이 들어갑니다. 조용히 다른 값으로 바꾸지 않고, 어느 관절을 몇 도에서 멈췄는지 알려 줍니다. 안 막았으면 `clamped`가 없습니다.

| 항목 | 뜻 |
|------|------|
| `bone` | 멈춘 본 |
| `reason` | 쉬운 말의 이유. 예: `왼 무릎은 반대로 굽지 않습니다` |
| `limit_deg` | 멈춘 한계 각도 |
| `attempted_deg` | AI가 시킨 각도 |

### 따라 하기: 무릎을 반대로 꺾으라고 시켜 보기

1. AI에게 "왼쪽 종아리 `calf_l`을 0.5초에서 월드 X로 -70도 돌려 줘"라고 시킵니다. 이 방향은 무릎이 뒤로 꺾이는 쪽입니다.
2. 답에 이런 `clamped`가 들어옵니다.

```json
{
  "bone_index": 12,
  "time": 0.5,
  "clamped": [
    { "bone": "calf_l", "reason": "왼 무릎은 반대로 굽지 않습니다", "limit_deg": 5.0, "attempted_deg": 70.0 }
  ]
}
```

3. 키는 5도에서 멈춘 자세로 찍혔습니다. AI가 알아채고 `[70, 0, 0]`처럼 정상 방향으로 다시 시키게 합니다.
4. 로봇이나 괴물처럼 정말 막지 말아야 하면 `"apply_limits": false`를 줍니다.

이미 범위를 넘은 자세에서는 더 나빠지는 쪽만 막습니다. 포즈 붙여넣기와 파일 불러오기는 제한하지 않습니다.

## 점 표시: `set_main_joint`, `get_main_joints`

### 무엇을 하나

뷰포트에 큰 점으로 보일 **주요 관절**을 본마다 직접 정하고 읽습니다. 화면의 본 우클릭 **점 표시 ▶**와 같습니다. 보이는 것과 고르기만 바뀌고 움직임은 그대로입니다. [화면 설명서](#보조 본 숨기기와 주요 관절 직접 지정)의 보조 본 숨기기를 보세요.

### `set_main_joint` 인자

| 이름 | 하는 일 |
|------|------|
| `bone` 또는 `bones` | 정할 본 하나, 또는 여러 개 |
| `mode` | `main`(주요 관절로), `aux`(보조 본으로), `auto`(직접 정한 것을 지우고 자동으로). 그 밖의 값은 오류 |
| `mirror` | `true`면 반대쪽 본도 함께 정함. 처음은 `false` |

응답은 `changed`(바뀐 본 이름들), `mode`, `overrides`(지금 직접 정해 둔 전부)입니다. 정한 값은 프로젝트에 저장되고, 다른 모델을 열면 지워집니다.

### `get_main_joints` 인자와 응답

| 이름 | 하는 일 |
|------|------|
| `all` | `true`면 모든 본의 `effective_main`(지금 큰 점인지), `auto_main`(자동 기준으로는 큰 점인지), `override`(직접 정한 값)를 `bones`에 담아 줌 |

기본 응답은 `main_bones`(지금 큰 점인 본), `overrides`, `all_shown_without_limbs`(팔다리를 못 찾아 전부 보이는 모델인지)입니다.

### 따라 하기: 옷자락 본을 주요 관절로

1. AI에게 "이 기사 모델에서 옷자락 본 `cloth_front_l`을 주요 관절로 지정해 줘. 오른쪽 짝도 같이"라고 시킵니다.
2. AI가 부릅니다.

```json
{ "name": "set_main_joint", "arguments": { "bone": "cloth_front_l", "mode": "main", "mirror": true } }
```

3. 답의 `changed`에 `cloth_front_l`과 `cloth_front_r`이 들어옵니다.
4. `get_main_joints`를 부르면 `main_bones`에 두 본이 들어 있습니다. 앱 화면에서도 큰 점으로 보입니다.
5. 되돌리려면 `"mode": "auto"`로 다시 부릅니다.

`capture_viewport`의 그림에는 이 값과 상관없이 모든 본이 그려집니다. AI가 손가락과 비틀림 본을 그림으로 확인할 수 있게 하기 위해서입니다.

## 상체 명령 세 가지

animation_guide에 {"topic":"upper_body"}를 주면 제작 순서를 읽습니다. [상체 동작](#상체 동작)에서 프레임별 예시를 확인할 수 있습니다.

- pose_upper_body로 한 자세를 잡습니다. {"time":0.5,"spine":{"turn_deg":20},"head":{"stabilize":1}}은 가슴을 오른쪽으로 돌리며 시선을 유지합니다.
- analyze_upper_body로 자세를 읽습니다. {"time":0.5,"two_handed":true}에서 issues와 two_hand_drift를 확인합니다.
- polish_upper_body로 구간을 다듬습니다. {"start_time":0.1,"end_time":0.9,"wrist_relief":true}를 주고 before_score와 after_score를 비교합니다.

## 소품과 내부 본을 조작하는 예

1초 이상인 클립에서 `attach_prop`으로 뚜껑이 있는 소품을 붙인 뒤 반환된 `index`를 씁니다. 예시는 첫 소품(0번)에 `lid`라는 본이 있는 경우입니다.

1. `get_prop_bones`에 `{"index":0}`을 보내 본 이름, 부모 번호, 처음 자세와 현재 자세를 확인합니다.
2. `set_prop_transform`에 `{"index":0,"translation":[0,0.02,0],"scale":[1,1,1]}`을 보내 붙인 본에서 2 cm 위로 옮깁니다.
3. `set_prop_bone_pose`에 `{"index":0,"bone":"lid","time":0,"reset":true}`를 보내 시작 자세를 기록합니다. 이어서 `{"index":0,"bone":"lid","time":0.5,"rotation_deg":[60,0,0]}`을 보냅니다.
4. `get_prop_bones`에 `{"index":0,"time":0.25}`를 보내 중간 자세를 봅니다. `undo`와 `redo`로 되돌리고 다시 적용할 수 있습니다.

`set_prop_bone_pose`는 작업실 관절 제한 설정을 따릅니다. 한 번만 제한을 적용하거나 끄려면 `apply_limits`를 `true` 또는 `false`로 보냅니다. 요청한 자세가 제한에 걸려 바뀌면 응답의 `clamped`가 `true`입니다.

`trim_clip`으로 0.5~1.5초를 남기면 1초의 소품 키도 0.5초로 옮겨집니다. `retime_segments`의 배속도 캐릭터와 소품에 함께 적용됩니다. 각 편집은 `undo` 한 번으로 되돌립니다.

두 편집 도구 모두 `time`이 있으면 활성 클립의 해당 초에 키를 찍고, 생략하면 정적 기본값을 바꿉니다. 키가 있으면 그 값이 우선합니다. `set_prop_bone_pose`에 `{"index":0,"bone":"lid","clear_keys":true}`를 보내면 이 클립에서 뚜껑 키를 지우고 기본 자세로 돌아갑니다. 위치는 부모 기준 m, 회전은 XYZ 순서의 각도이며 조회 결과의 회전은 [x,y,z,w] 쿼터니언입니다. 크기는 각 축에 양수를 씁니다. 일부만 전달하면 나머지는 유지합니다. 소품을 떼면 뒤 번호가 바뀌므로 `get_scene_info`로 확인하세요.

## 체형별 공격을 만들고 확인하기

`compose_motion`에서 계획에 목표와 타격 시간을 주면 `report.strike.contact`에 프레임 사이를 포함한 접촉 여부와 속도가 나옵니다. 다듬기 전후의 접촉과 `report.elbow_peak`를 비교하는 절차는 [동작 시안](동작시안.md)에 있습니다.

직접 작성한 계획은 `preview_attack`에 `base_clip`과 `plan`을 보내 먼저 확인합니다. 60fps에서 33f에 찌른 뒤 두 번 일어나면 같은 입력에 `"smooth_recovery":true`를 더해 `recovery.before`와 `after`를 비교합니다. 자세한 절차는 [타격 후 한 번에 일어서는 안을 미리 보기](공격시안.md#타격-후-한-번에-일어서는-안을-미리-보기)를 보세요.

전체 길이와 타격 박자는 따로 정할 수 있습니다. `attack_profile {"kind":"thrust","duration":2.4,"base_clip":0,"hit_time":0.6}`은 36f에 치고, 같은 2.4초에 `hit_time`을 생략하면 73f에 칩니다. 타격 앞뒤에는 각각 27프레임 이상을 둡니다. 실제 시각은 `review_args`를 읽으세요. `rhythm.coupled_grip`을 켠 계획에서 시작과 끝의 손 자세를 잇는 시간은 `rhythm.grip_blend_s`에 초 단위로 따로 지정합니다. 예를 들어 `[0.168,0.063]`은 복귀 쪽을 짧게 둡니다. 각 수는 0.05~0.25초입니다.

[체형별 공격 시안과 타격 검사](공격시안.md)는 `animation_guide {"topic":"combat"}`으로도 읽습니다. 대기 클립 0에 무기를 붙인 상태에서 `attack_profile {"kind":"thrust","duration":2,"base_clip":0,"variant":"auto"}`를 호출합니다. `candidates`의 무기 최저점, 신발 높이 보정(`sole_lift`), 타격 뒤 골반 최저점(`settle`), 가장 빨리 회전한 관절과 경고를 확인하세요. 선택한 `plan`에 새 이름을 붙여 `base_clip:0`과 함께 `compose_motion`에 보내고 `review_attack {"kind":"thrust","start_time":0,"hit_time":1.016667,"recovery_start":1.146667}`으로 검사합니다. 상대가 있으면 프로필에 `"target":{"distance":1.9,"angle":12,"height":[0.8,1.05],"radius":0.16}`을 추가합니다. 같은 목표를 고정하고 끝쪽 중심선의 `target_reached_at_speed`와 실제 표면의 `surface_reached`, `surface_reached_at_speed`를 구분합니다. `surface_contact.first_local`과 `face.edge_fraction`으로 접촉 위치를 봅니다. 3초 찌르기에서 126~154f에 물리는 발에 `"roll":"return"`을 주고 `plan.rise`에 `{"from":1.92,"until":2.98}`을 넣는 [회복 동작 예시](동작시안.md)도 있습니다. `surface_contact.first_offset_ms`가 +50이면 60fps에서 표시보다 3프레임 늦게 닿은 것입니다. `first_part`, `first_side`, `closing_speed_m_s`와 후보별 `aim_fit`, `strike.contact`도 확인합니다. 다른 길이는 프로필에서 받은 `review_args`를 `review_attack`에 그대로 보내면 시안과 같은 방향과 구간으로 봅니다. 2.4초 가로베기의 `variant:"advance"`는 23~42f에 뒷발을 당겨 73f에 타격합니다. `speed_fraction_at_hit`으로 표시 순간의 속도를 확인하고 `delivery`의 30fps 환산값으로 다른 체형과 손 속도, 골반 이동량을 비교합니다. 미리보기와 검사는 편집하지 않습니다.

## 타격 가속과 발 회전

`attack_profile {"kind":"sweep","duration":2.6,"base_clip":0}`에서 선택된 시안의 `adjustments`를 봅니다. `acceleration`이나 `strength`를 지정하면 추가 자동 조절을 건너뜁니다. 직접 합성할 때는 `plan.rhythm.acceleration`(0~1), `plan.pivots` 각 항목의 `heel_deg`(0~30도)를 바꿉니다. [78f 타격 비교](공격시안.md)와 [141~165f 발 회전](동작시안.md)을 참고하세요.

## 뒤에서 보이는 무기와 손의 면적

60fps에서 타격이 78f인 클립에 `review_attack {"kind":"sweep","hit_time":1.3,"prop":0,"view":{}}`을 호출합니다. [체형별 공격 시안과 타격 검사](공격시안.md)에서 `visibility.least_visible_frame`과 실제 자세를 비교하는 방법을 확인하세요. `view`를 주지 않으면 메시를 투영하지 않습니다.

## 타격 뒤 무기의 이동 거리

60fps에서 78f에 내려치는 클립을 `review_attack {"kind":"impact","hit_time":1.3,"prop":0,"end_time":1.65}`로 검사합니다. `follow_through.path_m`은 83~99f의 경로 길이입니다. [내려친 뒤 무기가 멈추는 구간](공격시안.md)에서 무기가 거의 멈춘 시간, 골반에서 옆으로 떨어진 거리와 자동 적용 범위를 확인하세요. 목표가 없는 새 공격은 [타격 박자와 무릎 검사](공격시안.md)에서 `strike_phase`와 `recovery_support`를, 무기가 뒤따라오는 시점은 같은 문서의 `arrival`과 `arm_load`에서 확인하세요. 긴 자루가 몸에 걸리면 [무기 충돌 위치](동작시안.md)에서 `weapon_clashes`를 확인하세요. 실제 목표를 `target`에 주면 `surface_contact.after_hit`에서 처음 닿은 날의 한 점이 81, 84, 87, 93, 99f에 어느 쪽으로 이동했는지도 확인할 수 있습니다.

## 합성한 키에서 신체 한계 확인하기

`check_body_limits {"show_rig":true}`로 전체를 읽고 `findings`에서 최초로 살펴볼 시각을 찾습니다. [신체 한계 검사](#신체 한계 검사)에서 끝 프레임이 소수인 예와 작은 초과량을 읽는 방법을 확인하세요.

## 한 번 베기의 완성 판정

합성 전 기준 클립이나 검사할 기존 클립에서 아래 도구를 순서대로 호출합니다. 기준 클립에 잠근 조건은 합성·다듬기 결과에 이어집니다. 같은 이름의 결과 클립에 이미 조건이 있으면 그 조건을 유지합니다.

```json
{"name":"lock_slash","arguments":{"target":{"distance":1.5,"angle":0,"height":[0.9,1.5]},"min_speed_mps":10,"direction":"any","cut_edge":"outer"}}
```

`direction`은 any, left, right, up, down 중에서 정합니다. `cut_edge`는 `outer` 또는 `inner`입니다. 안쪽을 향한 낫은 소품에 실제 날 축(예: `"blade_edge":"-x"`)과 `"double_edged":false`를 지정하고 `grip_edge_side`가 `inner`인지 확인한 뒤 `"cut_edge":"inner"`로 제출합니다. 외날의 반대편은 계속 `back_spine`으로 차단됩니다. 잠근 뒤 `compose_motion`과 `refine_motion`의 `slash_validation`에서 상태와 차단 수를 확인하고 `motion_validation.issues`에서 미충족 조건을 읽습니다. 합성 당시의 문자열 경고는 참고로 덧붙이며 수동 편집 후에는 현재 클립에서 다시 측정한 결과를 사용합니다.

```json
{"name":"validate_slash","arguments":{}}
{"name":"finalize_slash","arguments":{}}
```

`validate_slash`의 passed는 검사 통과입니다. `finalize_slash`가 finalized를 반환할 때만 완성으로 보고합니다. blocked 또는 unverified이면 MCP의 isError도 true입니다. issues에서 blocking이 true인 항목을 확인하고 수정한 뒤 다시 호출합니다. 예를 들어 60fps에서 약 50프레임에 7.74m/s로 처음 닿으면 10m/s 조건을 만족하지 못합니다. 접촉점과 전후 속도를 함께 확인하세요.

`batch`에서 `finalize_slash`가 차단되거나 확인 불가이면 그 자리에서 멈춥니다. `quiet:true`여도 판정 결과와 중단 위치를 돌려줍니다. 예를 들어 완성 판정 다음에 저장을 넣으면 통과했을 때만 저장합니다. 앞에서 실행한 편집은 유지됩니다. 검사 결과와 관계없이 다음 작업을 계속하려면 `validate_slash`를 쓰세요.

## 제작 전에 스타일 잠그기

모델을 열기 전에도 목록과 수치 범위를 볼 수 있습니다. 각 목록의 행은 ID, 한글, 영어 순서입니다. AI는 역할과 행동을 먼저 고르고 조합한 범위가 실제 요청과 일치하는지 확인합니다. 여러 작업실에서는 각 호출에 같은 scene을 사용합니다.

```json
{"name":"list_motion_styles","arguments":{}}
{"name":"preview_motion_style","arguments":{"action":"walk","preset":"noble","build":"tall","personality":"proud","emotion":"calm","weapon":"greatsword","state":"normal","required":["support_knee"]}}
```

모델과 무기를 준비한 뒤 기준 자세에서 새 클립을 만들고 잠급니다. 다음 예는 1.6초 두 걸음 시안입니다. 실제로는 미리보기의 gait_hint와 모델의 신장, 요구한 이동 속도를 보고 period와 speed를 정합니다. 스타일 잠금은 키나 생성 계획을 몰래 고치지 않습니다.

```json
{"name":"new_clip","arguments":{"name":"NobleBase","duration":1.6}}
{"name":"lock_motion_style","arguments":{"action":"walk","preset":"noble","build":"tall","personality":"proud","emotion":"calm","weapon":"greatsword","state":"normal","required":["support_knee"],"loop_required":true,"ground_speed_mps":0.8,"overrides":{"support_knee":{"limit":[0,30],"weight":2}}}}
{"name":"make_gait","arguments":{"plan":{"name":"NobleWalk","speed":0.8,"period":1.6}}}
{"name":"validate_motion","arguments":{}}
{"name":"finalize_motion","arguments":{}}
```

예를 들어 `new_clip`으로 60fps, 0.4초짜리 `Hit_Add`를 만든 직후 `submit_production_intent`에 다음 값을 보냅니다.

```json
{"purpose":"맞은 충격으로 등불과 갈고리만 흔들린다","attack_type":"none","loop":false,
 "accessory_only":true,"target_bones":["lantern_l","hook_r"],"min_turn_deg":10,
 "style":{"preset":"golem","action":"hit","rig":"human","weapon":"none","loop_required":false}}
```

0·12·24프레임에서 두 부속을 각각 0° → 15° → 0°로 움직입니다. `save_project` 후 같은 세션에서 `run_production_checks`를 호출해 `accessory` 두 줄, `joint_limits`, `floor_contact`를 확인합니다. 등불이나 갈고리 하나만 움직이면 실패합니다. 정지 자세는 `static_pose`, 다리 없는 뼈대는 `style.rig="nonhuman"`, 두 손이 한 구간에 닿는 타격은 `hits` 안의 `simultaneous_both`를 사용합니다. 2타라면 `add_marker`에 `{"markers":[{"name":"WeaponTrace","time":0.4,"end_time":0.5},{"name":"WeaponTrace","time":0.9,"end_time":1.0}]}`를 보내고 `events`에서 마커와 타격 수가 둘 다 2인지 확인하세요.

내보낼 클립이면 `lock_motion_style` 대신 같은 조합을 `submit_production_intent`의 `style`에 넣어 목적과 함께 제출하고, 마지막에 `run_production_checks`를 부릅니다. 자세한 양식은 [제작 의도와 내보내기 검사](내보내기검사.md)에 있습니다.

- 조합 축은 rig, build, preset, personality, emotion, weapon, action, state입니다. 미리보기의 rules를 확인합니다. overrides는 항목 ID별로 ideal, allowed, warning, limit의 [최소, 최대], weight(0.01~100), required를 지정합니다. 각 범위는 앞의 범위를 포함해야 합니다. 필수 항목 충돌은 오류입니다.
- make_gait, compose_motion, refine_motion은 잠근 기준을 결과에 이어받고 motion_validation을 돌려줍니다. 같은 이름으로 이미 잠긴 시안을 교체하면 그 시안의 조건을 유지합니다. 검격에서는 slash_validation도 유지됩니다. 새 조건은 별도 시안으로 시작하세요.
- 검격 예시는 lock_motion_style에 {"action":"slash","preset":"knight","power":"strong","weapon":"right","target":{"distance":2.8},"hit_window":[0.83,0.93],"cut_edge":"outer","min_score":80}을 보냅니다. light, normal, strong, full은 각각 8, 12, 16, 20m/s의 제작용 기준입니다. 기존 lock_slash 조건과 충돌하면 잠금에 실패합니다. 찌르기도 target이 필요합니다.
- duration_s는 길이, travel_m과 travel_angle은 첫 골반 기준 이동 거리와 방향입니다. ground_speed_mps와 ground_angle은 제자리 보행에 더할 이동 속도와 방향입니다. 실제 루트 이동이 있다면 속도 0을 사용합니다. 피격에서 event_s는 충격 시각입니다. view에는 yaw와 pitch를 도 단위로 넣습니다. floor_y는 미터입니다.
- 검사 결과에서 categories는 배점, checks는 근거, required는 필수 검사 수, coverage는 측정 수, style_results는 구간과 통계, issues는 기존 경고까지 포함한 목록입니다. genre_report는 장르 진단의 원래 값입니다. 모델의 품질 예측값은 합산하지 않습니다.
- 미측정 필수 조건이 있으면 unverified, 위반은 blocked입니다. passed는 검사만 통과한 상태입니다. finalize_motion에서 finalized를 받은 경우에만 완성으로 보고합니다. 실패하면 MCP isError가 true이며 batch도 멈춥니다. 조건을 완화하지 말고 해당 프레임의 키를 고친 뒤 다시 검사합니다.

## 특수 뼈대와 양손 파지 검사

preview_motion_style에 {"rig":"winged","preset":"beast","action":"walk"}로 날개형 두발, {"rig":"multiped","preset":"beast","action":"walk"}로 다족형, {"rig":"flying","preset":"beast","action":"idle"}로 비행체의 적용 조건을 확인합니다. lock_motion_style 뒤 validate_motion의 measurements.detected_rig와 feet를 확인합니다. 실제 뼈대와 다른 유형을 잠그면 완성이 차단됩니다. 다족형에는 고정된 보행 주기를 제시하지 않습니다.

무기 설정 two_hand는 양손 파지를 검사합니다. right, left, greatsword, none은 자동 양손 판정을 사용하지 않습니다. auto는 손에 든 무기 축에 보조 손이 가까운지 확인합니다. analyze_upper_body 단독 실행에서는 two_handed로 직접 지정합니다. 예를 들어 {"start_time":0.5,"end_time":1.0,"two_handed":true}로 60fps에서 30~60프레임의 파지를 확인합니다.

## 잠금 이력과 차단 위치 읽기

제자리 60fps 걷기는 lock_motion_style에 {"action":"walk","preset":"noble","ground_speed_mps":1.2}를 넣습니다. 몸이 1초에 1m 전진하면 속도를 생략하고 travel_m을 1, loop_required를 true로 지정할 수 있습니다. 제자리에서 속도를 생략하면 planted_slip_cm_30fps가 미측정입니다. planted_slip에는 접지 양 끝을 제외한 표본 수(samples), 1/30초당 이동 거리의 중앙값(median), 75백분위수(p75), 최대값(peak), 몸 이동 반영 여부(carries_travel)가 나옵니다. 단위는 cm입니다. 걷기와 옆걸음의 중앙값 한계는 1cm입니다. run의 한계는 max(1, 속도 × 100 ÷ 30 × 0.25)입니다. 속도는 제자리이면 ground_speed_mps를, 직접 이동이면 실측 수평 이동 거리(m)를 클립 길이(초)로 나눈 값을 씁니다. 예를 들어 ground_speed_mps가 3이면 2.5cm까지 통과합니다. 비사람형에 lock_slash를 호출하면 지원하지 않는 이유를 반환합니다.

validate_motion과 finalize_motion의 `measurements.checked_props`는 따로 붙인 소품 번호입니다. `measurements.embedded_weapons`는 모델의 `weapon*`·`wpn_*` 본과 자식에 연결된 메시를 별도로 나열합니다. 본 이름(bone), 정점 수(vertex_count), 바닥 아래 프레임 수(below_floor_frames), 최소 여유(min_clearance_cm)와 해당 프레임(frame)을 확인하세요. 기본 바닥은 Y=0m이며 `floor_y`로 바꿉니다. 예를 들어 여유가 −8.27cm이면 `embedded_weapon_floor_cm`이 한계 5cm를 넘어 차단됩니다. 사람형 run에서 발볼 본이 있으면 이 본의 이동으로 미끄러짐을 잽니다.

validate_motion과 finalize_motion은 lock_history에 잠금·해제·다시 실행·재잠금 순서와 조건을 반환합니다. MCP undo 뒤 필수 조건을 빼거나 범위를 넓히고 다시 잠그면 relaxed_after_mcp_undo가 true이고 relaxed_lock으로 차단합니다. 동작 또는 표적을 바꾼 경우에도 원래 기준을 보장할 수 없어 차단합니다. 원래 기준으로 복원하면 이력만 남습니다. 예를 들어 0번 클립의 잠금을 되돌린 뒤 make_gait에 base_clip을 0으로 주면 새 클립에도 기존 이력이 이어집니다. 합성 응답의 slash_validation은 status와 blocking_count만 제공합니다.

측정한 소품 번호는 measurements.checked_props에서 확인합니다. 예를 들어 issues의 data에 prop_index가 1, frame이 30, time_s가 0.5라면 두 번째 소품의 30프레임을 확인하세요.

## 양손으로 꼭 잡아야 하는 구간

60fps, 1초 검격에서 24~36프레임에만 두 손으로 잡고 앞뒤에는 손을 떼려면 `lock_motion_style`에 `{"preset":"knight","action":"slash","weapon":"two_hand","target":{"distance":2},"hit_window":[0.4,0.6]}`을 보냅니다. 검격·찌르기는 첫 접촉 시각도 확인합니다. 방어는 이 구간을 방어 시간으로 씁니다. `"grip_window":[0.3,0.7]`을 추가하면 양손 검사는 이 구간(18~42프레임)을 우선합니다. 전 구간 고정이 필요할 때만 `[0,1]`처럼 시작부터 끝까지 지정합니다. 구간은 잠글 때 초 단위로 지정하며 검사나 완성 판정에서 바꿀 수 없습니다.

두 구간을 모두 생략하면 보조 손이 자루에서 20cm 이내인 연속 구간마다 새로 기준을 잡고 손이 미끄러지는지 봅니다. 양손 검격·찌르기·방어에서는 한 번에 0.1초 이상(60fps에서 6프레임, 30fps에서 3프레임) 연속으로 잡아야 합니다. 0.1초보다 짧은 클립은 처음부터 끝까지 잡아야 합니다. 이동·피격·경직·사망 등에서는 한 손으로만 들거나 손을 떼고 다른 자리에서 다시 잡아도 됩니다. 이때도 `grip_window`를 지정하면 그 안에서는 두 손으로 잡아야 합니다. 손을 억지로 붙여 어깨와 손목이 꼬이지 않도록 구간과 손 위치를 먼저 확인하세요.

검격 전용 `lock_slash`에도 `{"target":{"distance":2},"weapon":"two_hand","grip_window":[0.4,0.6]}`을 사용할 수 있습니다. `validate_motion`에서 `secondary_distance_cm`(자루까지 거리)과 `secondary_grip_cm`(잡은 자리에서 이동한 거리)을 확인합니다. MCP로 되돌린 뒤 필수 구간을 줄이거나 지우면 `relaxed_after_mcp_undo`가 켜지고 완성이 차단됩니다.

## 걸음 검수 예시

1. `lock_motion_style`에 `{"action":"walk","preset":"knight","arm_posture":"relaxed","ground_speed_mps":0.75}`를 넣습니다. `arm_posture`는 `preserve`(기본, 기존 자세), `relaxed`(빈손 내리기), `threat`(위협 자세 허용) 중 하나입니다.
2. `make_gait`에 `{"plan":{"period":1.0,"speed":0.75,"arm_posture":"relaxed"}}`를 넣습니다. 보행 잠금에서 팔 자세를 직접 지정한 경우에만 그 값을 따릅니다. 잠글 때 생략했거나 대기 동작을 잠갔다면 걸음을 만들 때 자유롭게 지정할 수 있습니다. 아래팔에 방패를 단 쪽은 빈손 높이를 재지 않습니다. 생성은 `undo`로 되돌릴 수 있습니다.
3. `validate_motion`에서 `surface_overlaps`의 부위 쌍·최대 깊이·프레임, `knees.left`와 `knees.right`의 최소 굴곡·최대 도달률과 `events`, `free_arm_raised_pct`의 왼손·오른손 비율을 확인하세요. 예를 들어 60프레임/초에서 28→30프레임에 무릎이 25도에서 1도로 펴졌다면 초당 720도로 차단됩니다. 측정하지 못한 손의 비율과 측정할 수 없는 표면의 `surface_overlaps`는 `null`입니다. 표면 검사에서 겹침을 찾지 못하면 빈 배열입니다.

## 움직임 비교 `analyze_manifold`

활성 클립에서 다시 볼 만한 약 0.5초 구간과 전체 움직임의 차이를 찾습니다. 읽기 전용이며 키, 레이어, 실행 취소 기록, 제작 판정, 내보내기를 바꾸지 않습니다. **비교 자료와 비슷해도 오류가 있을 수 있습니다.** 발 접지, 무기 파지, 소품 충돌과 타격은 따로 확인하세요.

1. 신뢰하는 로컬 팩의 두 파일(`gate.json`, `windows.npz`)을 제공자가 별도로 보관한 SHA-256과 대조한 뒤 `%APPDATA%\AnimStudio\models\manifold\`에 놓으세요. 다른 위치를 쓰려면 시작 전에 `ANIMSTUDIO_MANIFOLD_DIR`을 로컬 절대 폴더로 설정합니다. 이 값이 틀려도 기본 폴더로 전환하지 않습니다. 창에 연결했다면 창을 실행한 환경이 기준입니다. 네트워크 경로, 상위 폴더 이동, 링크, 재분석 지점은 지원하지 않습니다. 팩은 프로그램에 포함되지 않습니다.
2. 프로젝트를 열고 `select_clip`으로 클립을 고른 뒤 `{"name":"analyze_manifold","arguments":{}}`를 호출합니다. 모델 경로나 동작군, 기준값은 인자로 지정할 수 없습니다. `validate_motion`은 팩이 있을 때만 맨 위 `manifold`에 요약을 덧붙입니다. `pending`이면 잠시 뒤 상세 도구를 다시 부르세요.
3. 다음은 60fps, 3초 클립의 합성 응답 일부입니다.

```json
{
  "schema":"manifold-advisory/1", "advisory_only":true, "state":"ready",
  "sample_count":91, "windows":{"selected":11,"valid":10,"dropped":1},
  "m4":{"score":2.9,"start_sample":30,"start_s":1.0,"last_sample_s":1.46666667,
        "axes":[{"id":"elbow_mean","rms_z":1.3},{"id":"pelvis_bob_norm","rms_z":0.9}]},
  "m2":{"family":"run","score":9.1,"axes":[{"id":"duration_s","raw":3,"center":0.9,"contribution":31.2}]},
  "notes":["duration_sensitive","human_review_required"]
}
```

전체 클립의 `fixed_metrics.key`는 체형/동작군/길이/수평 속도 구간입니다. `axes`에서 `id`, `raw`, `range`(P05~P95), `n`, `state`를 확인하세요. 팔꿈치 폭 `elbow_rom_max`가 35°이고 참고 범위가 40~70°라면 `low`입니다. `high`는 상한 초과, `within`은 범위 안, `missing`은 측정 불가, `small_sample`은 20건 미만, `no_reference`는 자료 없음입니다. `auxiliary_activity.share_pct`와 `reference_pct`는 부수 본의 활동 비중과 외부 참고 구간입니다. 둘 다 비차단 안내입니다.

팩 제공자는 `gate.json`에 선택 항목 `conditions_v1`을 넣을 수 있습니다. 키는 큰 이족으로 분류하는 바인드 높이 `giant_m`, 길이(초)·수평 속도 95백분위(m/s)의 두 경계 `duration_s`·`speed_mps`, 비중 구간 `activity_pct`, 조건별 표 `cells`입니다. 경계와 같은 값은 높은 구간에 넣습니다. 예를 들어 `cells["biped_humanoid/walk_fwd/medium/slow"]["elbow_rom_max"]`에 `{"n":30,"p05":40,"p95":70}`을 넣습니다. 체형은 `biped_humanoid` 또는 `biped_giant`, 길이는 `short/medium/long`, 속도는 `still/slow/fast` 중 하나입니다. 조건이 일치하지 않으면 다른 구간으로 대체하지 않습니다. 기존 팩도 그대로 쓸 수 있습니다.

`m4`는 비교 자료와 차이가 가장 큰 구간입니다. 위 예시에서는 시작 1초(0부터 세어 60프레임)부터 마지막 표본 1.467초(88프레임)까지 앞뒤를 함께 재생해 팔꿈치 굽힘과 골반 높이 변화를 살펴보세요. `rms_z`는 차이의 크기만 나타냅니다. `m2`는 전체 클립의 관측값(`raw`)과 동작군 중심(`center`)을 보여 줍니다. `missing`은 측정하지 못한 항목입니다. 반복 동작에 `duration_sensitive`가 표시되면 반복 횟수와 이동 속도를 맞춘 뒤 비교하세요. `speed_source`가 `ground_speed_mps`이면 명시한 속도를 분석에만 더했습니다.

`above_reference`는 자료의 기준을 넘었는지만 알려 줍니다. 점수를 합산하거나 합격 여부로 사용하지 마세요. `partial`은 동작군이 불명확해 전체 비교가 빠진 경우입니다. `unsupported`는 비이족(`non_biped`), 30Hz 환산 15표본 미만(`too_short`), 정지 추정(`static_candidate`), 완전한 구간 없음(`no_complete_window`) 등을 뜻합니다. `unavailable`이면 경로와 파일 두 개(`pack_missing`, `pack_invalid`) 또는 분석 한도(`budget_exceeded`)를 확인하세요.

## 동작 품질 자동 보정과 W00 측정 (`motion_quality`, `evaluate_motion_quality`)

AI 에이전트가 상황별 JSON 레시피, 15개 도구 파라미터, W00 합격 기준, 파지 7대 게이트 차단 복구표를 한 번에 읽으려면 `animation_guide {"topic": "quality"}`를 호출하거나 [동작품질_에이전트_가이드.md](../동작품질_에이전트_가이드.md)를 참고합니다.

원본 키와 잠근 본을 바꾸지 않고 전용 `Quality: ...` 덮어쓰기 레이어에 보정을 적용합니다. 통합 계약 `motion_quality`는 `mode`로 `preview`, `apply`, `toggle_all`, `clear_all`을 고르며, `preview`가 돌려준 `input_version`을 `apply`의 `expected_version`에 넘기면 중간에 모델·클립·소품·설정이 바뀐 경우 적용을 거부합니다(재생 시각만 바뀐 경우는 허용). `arguments`와 중첩 `params`에는 명시적 `null`이 아닌 JSON 객체(`{}`)를 넘겨야 합니다.

| 명령 | 하는 일 | 주요 인자 |
|---|---|---|
| `evaluate_motion_quality` | 전환 속도 차이, 발 밀림·바닥 관통, 균형 이탈, 파지 오차, 프로젝트·FBX 왕복 오차 측정(읽기 전용) | `clip_index`, `boundary_s`, `floor_y`, `virtual_ground_vel_mps`, `fbx_roundtrip`(`unreal`/`unity`/`both`), `fbx_anim_only` |
| `motion_quality` | 13종 보정의 미리보기·적용·전체 끄기·지우기 통합 호출 | `operation`, `mode`, `clip_index`, `expected_version`, `enabled`, `params` |
| `inertialize_transition` | W01 전환 관성과 속도 연결(오버슈트 방지, 보호 구간·접지 발 유지) | `boundary_s`, `boundaries_s`, `decay_s`, `bones`, `locked_bones`, `protected_ranges_s` |
| `warp_stride` | W02 접촉 유지 보폭 보정과 히스테리시스 발 고정(사람형·사족) | `stride_ratio`, `in_place`, `floor_y`, `virtual_ground_vel_mps`, `enter_height_m`, `exit_height_m` |
| `bake_weapon_grip_inertia` | W03 무기 관성 + 구간별 양손 파지 복원 및 파지 전환 | `prop_index`, `primary_hand`, `secondary_hand`, `grip_windows`, `mass_kg`, `weapon_length_m` |
| `warp_motion_target` | 지정 구간 루트 이동·방향을 목표 좌표에 맞춤(Motion Warping) | `start_s`, `end_s`, `target_pos`, `target_yaw_deg`, `preserve_post_offset` |
| `warp_orientation` | 하체 진행 방향 회전과 상체·시선 전방 유지(Orientation Warping) | `yaw_deg`, `pelvis_weight`, `spine_counter_weight`, `head_counter_weight`, `lock_feet` |
| `warp_slope` | 오르막·내리막 경사면 골반·다리 IK·발목 맞춤(Slope Warping) | `slope_deg`, `slope_dir_deg`, `pelvis_adapt`, `ankle_align` |
| `apply_procedural_lean` | 가감속·회전 구심 가속도 기반 몸 기울기(이중 기울기 방지) | `accel_lean_deg`, `turn_lean_deg`, `max_lean_deg`, `avoid_double_lean` |
| `generate_hit_reaction` | 부위·방향·세기 기반 연쇄 피격 반동과 감쇠 회복 | `hit_region`, `direction_world`, `hit_time_s`, `strength`, `rise_s`, `recovery_s` |
| `bake_active_ragdoll` | PD 스프링으로 원본 자세를 버티며 중력·충격에 반응 | `bones`, `stiffness`, `damping_ratio`, `muscle_strength`, `impulse_world` |
| `apply_look_at` | 3D 표적 또는 각도 조준을 척추·목·머리·눈에 분배(후방 급회전 방지) | `target_world`, `aim_yaw_deg`, `aim_pitch_deg`, `max_yaw_deg`, `spine_weight`, `head_weight` |
| `filter_motion_noise` | One-Euro 속도 적응형 떨림 제거(고속 타격 피크 보존) | `min_cutoff_hz`, `beta`, `bones`, `zero_phase`, `filter_root_translation` |
| `balance_center_of_mass` | 지지 다각형 기반 무게중심 안정화와 발 고정(공중 프레임 제외) | `strength`, `weapon_mass_kg`, `lock_feet`, `max_shift_m` |
| `apply_breathing_layer` | 루프 정수 주기 맞춤 독립 호흡·어깨·미세 체중 이동 | `breaths_per_min`, `chest_deg`, `shoulder_deg`, `sway_m`, `seamless_loop`, `lock_feet`, `lock_hands` |

### 따라 하기: 미리보기 버전 검증 후 전환 관성 적용

```json
{"name":"motion_quality","arguments":{"operation":"transition","mode":"preview","clip_index":0,"boundary_s":0.5,"decay_s":0.15,"bones":["spine_01","upperarm_l"],"protected_ranges_s":[[0.75,0.85]]}}
{"name":"motion_quality","arguments":{"operation":"transition","mode":"apply","clip_index":0,"expected_version":"<미리보기 input_version>","boundary_s":0.5,"decay_s":0.15,"bones":["spine_01","upperarm_l"],"protected_ranges_s":[[0.75,0.85]]}}
{"name":"evaluate_motion_quality","arguments":{"boundary_s":0.5,"fbx_roundtrip":"unreal"}}
```

적용 뒤 결과가 과하면 `{"name":"motion_quality","arguments":{"mode":"toggle_all","enabled":false}}`로 모든 `Quality: ` 레이어만 끄고 원본과 비교하거나 `undo`로 한 번에 되돌립니다.

## 정책 13 구간 입력 예시

모델을 열고 60fps, 2초인 새 Idle 클립을 준비합니다. list_motion_styles에서 axes와 gait_rigs를 확인합니다. preview_motion_style에는 아래 style 객체에 duration_s 2와 source_fps 60을 더해 보냅니다. timeline.boundaries의 advisory_s는 설명용이며 required_s는 0입니다.

submit_production_intent에는 아래 객체 전체를 보냅니다. 첫 편집 전에 접수 ID를 확인하세요.

```json
{
  "purpose": "적이 없는 동안 숨을 고르며 주위를 살피는 대기 동작",
  "attack_type": "none",
  "loop": true,
  "style": {
    "preset": "knight", "action": "idle",
    "rig": "human", "weapon": "none",
    "boundary_margin_s": 0.02,
    "segments": [
      {"start_s":0,"end_s":1,"body_mask":"full","action":"idle"},
      {"start_s":1,"end_s":2,"body_mask":"full","action":"idle"}
    ]
  }
}
```

시간 배열은 style 안과 폼 맨 위 중 한 곳에만 보냅니다. 접촉은 contacts의 part, on, start_s, end_s로, 사건창은 windows의 kind, start_s, end_s로 지정합니다. 예를 들어 48~54프레임의 판정창은 `{"kind":"active","start_s":0.8,"end_s":0.9}`입니다. 무기를 가지고 있는 경우 weapon_class는 `{"right":"sword"}`처럼 손별로 보냅니다. 타격은 hits의 time_s와 arc, initiation, side, power, hitstop_s를 확인하세요. 제작 후 run_production_checks와 get_production_status로 필수 결과와 보류 이유를 확인합니다.

## 정책 13 목표와 검사 응답 읽기

위 예시의 첫 구간에 `"stance":"upright"`, 둘째 구간에 `"stance":"crouched"`를 넣고 각각 `"local_required":["pelvis_height"]`를 더하세요. `preview_motion_style`의 `sensor_targets`는 클립의 새 측정 목표, `segment_targets`는 클립 설정과 각 구간 조건을 독립적으로 합친 목표입니다. `weapon_class`는 클립에만 두고 구간에는 `equip`과 `grip_mode`를 씁니다.

`validate_motion`의 `policy13.segments[]`와 제작 검사에서 `check`가 `style_diagnostics`인 행의 `measured.segments[]`를 비교합니다. `targets`는 목표, `signals`는 실측값, `results`는 판정입니다. `cycle_s`는 같은 발의 접지나 이륙으로 잰 주기입니다. 경계 설명 시간 `advisory_margin_s`가 0.02초여도 보호 시간 `protected_margin_s`는 0초입니다.

60개 규칙 중 59개에 측정을 연결했습니다. 새 21개는 기본적으로 비차단 제한 시험이며 `local_required`로 지정하면 한계를 넘거나 잴 수 없을 때 막습니다. 60fps에서 정확히 28프레임에 맞고 29~35프레임에 멈추면 `hitstop_s` 0.1초와 표식의 시작 조건에 맞습니다. 30프레임 시작은 늦습니다.

접촉 예시는 `"contacts":[{"part":"left_hand","on":"ground","start_s":0.2,"end_s":0.4}]`입니다.

바닥 접촉(`contacts`의 `on`이 `ground`)은 12부위에서 확인합니다. 양 발·손·무릎과 골반·몸통, 네발의 좌우 앞발·뒷발입니다. 매 프레임 해당 부위의 스킨 메시 표면에서 가장 낮은 점이 기준 바닥(`floor_y`)의 **−2cm~+3cm** 범위에 있어야 합니다. 예를 들어 손바닥이 2.5cm 파묻히면 차단합니다. 해당 부위에 묶인 스킨 메시가 없으면 미확인입니다.

손과 표면의 접촉률(`hand_surface_rate`), 외부 표면(`stairs_up`, `stairs_down`, `wall`, `cover`, `water`), 바닥 외 접촉(`on != ground`), 거꾸로 쥐기(`one_hand_reverse`), 붙잡기(`grab`)는 장면이나 손가락 정보가 더 필요합니다. 화면에서 선택할 수 없으며 필수 조건으로 보내면 자동 내보내기가 보류됩니다.
