# AnimStudio

리깅된 캐릭터(GLB/FBX)에 애니메이션을 만들고 다듬는 Windows용 데스크톱 툴입니다.
Rust + egui + wgpu로 만들었습니다.

주요 기능: FK/IK 포즈 편집, 레이어(Override/Additive), 타임라인·커브 에디터, 어니언 스킨,
리타겟, 루프·제자리·루트 모션 정리, 키 줄이기, 마커, 스프링·래그돌 등 물리 베이크,
GLB/FBX(Unreal·Unity) 내보내기, MCP 서버(`anim_mcp`)로 AI 에이전트 연동.

## 설치

[Releases](https://github.com/woojin0711-maker/AnimStudio/releases/latest)에서 `AnimStudio.exe`를 받아 실행합니다.
MCP 연동이 필요하면 `anim_mcp.exe`도 같은 폴더에 둡니다.

새 버전이 나오면 앱 상단에 **업데이트** 버튼이 나타나고, 누르면 내려받아 다시 시작합니다.
쓰기 권한이 있는 폴더(예: 바탕화면, 문서)에 두어야 업데이트가 됩니다.

FBX 내보내기는 Blender가 설치되어 있어야 합니다. 기본 위치에 없다면 환경 변수
`ANIMSTUDIO_BLENDER`에 `blender.exe` 경로를 지정합니다.

## 소스에서 빌드

```powershell
cargo run --release -p anim_app
```

## 새 버전 배포 (관리자용)

1. `Cargo.toml`의 `[workspace.package] version`을 올립니다 (예: `0.2.0`).
2. 커밋하고 같은 이름의 태그를 푸시합니다.

```powershell
git tag v0.2.0
git push origin main v0.2.0
```

GitHub Actions가 테스트, 빌드 후 릴리스를 만들고 `AnimStudio.exe`, `anim_mcp.exe`를 올립니다.
태그와 `Cargo.toml` 버전이 다르면 릴리스가 실패합니다.
