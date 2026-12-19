# Codex Migrate 한국어판

Windows와 macOS 사이에서 **로컬 Codex 대화 원본**을 백업하고, 필요한 세션만 골라 가져오는 도구입니다. OpenAI가 제작하거나 공식 지원하는 앱은 아닙니다.

## Windows에서 Mac으로 옮기기

1. Windows에서 Codex를 완전히 종료한 뒤 이 앱의 **백업**에서 로컬 Codex 데이터 폴더를 선택합니다.
2. 만들어진 `Codex_backup` 폴더와 **실제 작업 폴더**(소스, 결과물, 커밋하지 않은 작업 등)를 별도로 Mac에 복사합니다. Codex 데이터 폴더 밖의 작업 파일은 세션 백업에 자동으로 포함되지 않습니다.
3. Mac에서 Codex를 먼저 한 번 실행해 본인 계정으로 로그인한 뒤 종료합니다. 한국어판에서 **이전**으로 들어가 복사한 백업을 선택합니다.
4. 첫 시도에는 세션 하나를 골라 미리보기하고 새 프로젝트 폴더를 지정합니다. 가져오기 후 Codex를 열어 대화와 파일을 확인한 다음 나머지를 옮깁니다.

- 한국어 환경에서는 자동으로 한국어가 선택됩니다. 안 바뀌면 **Settings → Language → 한국어**를 고르세요.
- 대상 Mac에서 별도 로그인이 필요합니다. 계정, 로그인 토큰, 클라우드 대화는 이 도구가 옮기지 않습니다.
- 세션 백업에는 대화, 명령·실행 결과, 스크린샷, 로컬 경로 등이 들어갈 수 있습니다. 본인이 이동할 권한이 있는 데이터만 복사하고 백업은 공개 저장소에 올리지 마세요.
- 한국어 적용 범위는 데스크톱 UI입니다. CLI와 일부 내부 진단 메시지는 영어를 유지합니다.
- 기본 빌드에는 Windows 코드 서명 및 macOS 공증이 없습니다. 배포처와 체크섬이 확인된 파일만 실행하세요.

## 빌드

`cargo test --locked --features gui --all-targets` 후  
`cargo build --locked --release --features gui --bins`  
macOS 앱 패키징: `sh scripts/package-macos.sh`

원본: [Codex Migrate](https://github.com/ChenglongLi777/codex-migrate) (MIT). 포함된 한글 글꼴은 Noto Sans CJK KR의 수정 서브셋이며 [SIL OFL 1.1](assets/fonts/OFL.txt)을 따릅니다.
