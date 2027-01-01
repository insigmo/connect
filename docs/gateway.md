# Push-шлюз: запуск и ключи

Шлюз (`crates/gateway`) будит телефон через FCM (Android) и APNs (iPhone). Почему он
устроен так, описано в [design.md](design.md#push-шлюз). Здесь только то, что нужно
для работы.

Проверен на имитациях Google и Apple на одном компьютере. С настоящими сервисами ещё
не проверялся: проекта Firebase и аккаунта Apple Developer пока нет.

## Что нужно

- Сервер с Linux и доменное имя. Шлюз запускается в одном экземпляре: список отзывов
  лежит в файле, второй процесс с тем же файлом не запустится.
- Обратный прокси с TLS перед шлюзом. Сам шлюз принимает HTTP без шифрования, поэтому
  наружу его порт не открывается.
- Точные часы (NTP). Google и Apple отказывают, если время сервера заметно неверно.
- Исходящий доступ к `fcm.googleapis.com`, `oauth2.googleapis.com` и
  `api.push.apple.com`, порт 443.
- Ключи хотя бы одного из двух сервисов.

## Запуск

```
cargo build --release --locked -p connect-gateway
```

1. Создать ключ шлюза. Команда печатает открытый ключ, он войдёт в сборку приложения.
   Существующий файл она не заменяет.

   ```
   connect-gateway new-key /etc/connect-gateway/gateway.key
   ```

   Напечатать его ещё раз: `connect-gateway public-key <файл>`.

   Ключ гибридный, X-Wing (X25519 и ML-KEM-768), поэтому открытый ключ длинный: 1622 символа.
   Ключ на одном X25519, созданный сборкой до 01.01.2027, не подходит: создайте новый.

2. Написать `/etc/connect-gateway/gateway.toml`:

   ```toml
   listen = "127.0.0.1:8080"
   key_file = "/etc/connect-gateway/gateway.key"
   revocations_file = "/var/lib/connect-gateway/revoked"
   client_address_header = "X-Forwarded-For"

   [fcm]
   service_account_file = "/etc/connect-gateway/firebase.json"

   [apns]
   key_file = "/etc/connect-gateway/apple.p8"
   key_id = "..."
   team_id = "..."
   topic = "..."              # bundle ID приложения
   environment = "production" # или "sandbox"
   ```

   Раздел `[fcm]` или `[apns]` можно убрать, тогда телефоны этой системы не будятся.

3. Запустить: `connect-gateway run --config /etc/connect-gateway/gateway.toml`.

Любой параметр можно задать переменной окружения, она важнее файла:
`CONNECT_GATEWAY_LISTEN`, `CONNECT_GATEWAY_FCM_SERVICE_ACCOUNT_FILE`,
`CONNECT_GATEWAY_APNS_KEY_ID` и так далее. Без `--config` хватает одних переменных.
Неизвестное имя параметра останавливает запуск. Сами секреты в переменных не задаются,
только пути к файлам.

| Параметр | По умолчанию | Смысл |
|---|---|---|
| `listen` | `127.0.0.1:8080` | Где принимать запросы |
| `key_file` | обязателен | Секретный ключ шлюза |
| `old_key_files` | нет | Прежние ключи. В переменной пути разделяются как в `PATH` |
| `revocations_file` | обязателен | Список отзывов. Создаётся сам, рядом появляется `.lock` |
| `client_address_header` | нет | Заголовок, в который прокси пишет адрес клиента |
| `ca_file` | нет | Только для проверок: доверять лишь этим сертификатам |
| `fcm.url`, `apns.url` | настоящие сервисы | Только для проверок: адреса имитаций |

`client_address_header` за прокси обязателен по смыслу: без него все клиенты считаются
одним адресом и упираются в общее ограничение. Без прокси его указывать нельзя: клиент
подставит любой адрес.

### Служба systemd

```ini
[Unit]
After=network-online.target
Wants=network-online.target

[Service]
ExecStart=/usr/local/bin/connect-gateway run --config /etc/connect-gateway/gateway.toml
User=connect-gateway
StateDirectory=connect-gateway
Restart=on-failure
TimeoutStopSec=30
NoNewPrivileges=true
ProtectSystem=strict
ProtectHome=true
PrivateTmp=true

[Install]
WantedBy=multi-user.target
```

Файлы ключей должны читаться только пользователем `connect-gateway` (права `0600`).

### Прокси

Пример для Caddy. Он сам получает сертификат, дописывает `X-Forwarded-For` и без
директивы `log` не ведёт журнал запросов. В другом прокси журнал доступа нужно
выключить: в нём оказались бы IP-адреса.

```
push.example.org {
    reverse_proxy 127.0.0.1:8080
}
```

### Работа

- **Проверка состояния:** `GET /health` отвечает `200`. Это значит, что процесс жив, но
  ничего не говорит о Google и Apple.
- **Остановка:** `SIGTERM` или Ctrl+C. Новые запросы не принимаются, начатые получают
  до 15 секунд.
- **Журнал** идёт в stderr. В нём запуск, остановка и отказы сервисов, без токенов,
  разрешений и адресов.

| Запись в журнале | Что делать |
|---|---|
| `no access token from Google` | Проверить файл сервисного аккаунта и часы |
| `FCM does not accept the gateway` | Проверить, что в проекте включён Firebase Cloud Messaging API (V1) и у аккаунта есть право отправки |
| `APNs does not accept the gateway` | Проверить `key_id`, `team_id`, `topic`, окружение ключа и часы |
| `APNs refused a token: BadDeviceToken` у всех телефонов | `environment` не совпадает со сборкой приложения |
| `the list of revocations is full` | Больше миллиона отзывов. Скорее всего, кто-то шлёт выдуманные |

### Замена ключа шлюза

1. Создать новый ключ, указать его в `key_file`, прежний перенести в `old_key_files`.
2. Выпустить приложение с новым открытым ключом.
3. Через год после того, как прежним ключом перестали пользоваться, удалить его: столько
   действует разрешение.

Если ключ украден, прежний удаляется сразу. Старые разрешения перестают работать, пока
обновлённые приложения не раздадут новые.

### Копия на случай сбоя

Нужны копии `gateway.key` и файла отзывов. Без ключа все выданные разрешения бесполезны.
Без файла отзывов заблокированные контакты снова смогут будить телефон, пока их
разрешения не истекут. Прочитать или прислать сообщение они при этом не могут.

## Ключ Firebase (Android)

Делает владелец проекта. Названия пунктов в консоли могут немного отличаться.

1. Создать проект на [console.firebase.google.com](https://console.firebase.google.com).
   Google Analytics не нужен.
2. Добавить приложение Android с его `applicationId`. Сейчас это
   `dev.connect.messenger`, до публикации его нужно утвердить окончательно. Файл
   `google-services.json` понадобится задаче 2.2, шлюзу он не нужен.
3. Settings → Cloud Messaging: убедиться, что включён Firebase Cloud Messaging API (V1).
4. Settings → Service accounts → Generate new private key → Generate key. Скачается
   JSON, его путь указывается в `fcm.service_account_file`.

Этот аккаунт по умолчанию имеет права на весь проект Firebase. Безопаснее завести в
Google Cloud Console (IAM & Admin → Service Accounts) отдельный аккаунт только с ролью
Firebase Cloud Messaging API Admin и создать ключ для него. Подойдёт такой же JSON.

## Ключ Apple (iPhone)

Нужна платная подписка Apple Developer на того издателя, от имени которого выйдет
приложение, и роль Account Holder или Admin.

1. [developer.apple.com/account](https://developer.apple.com/account) → Certificates,
   Identifiers & Profiles → Identifiers → «+» → App IDs → App. Указать явный (Explicit)
   bundle ID и включить Push Notifications. Bundle ID записать в `apns.topic`, без
   `.voip`: шлюз добавит его сам.
2. Keys → «+». Дать имя, включить Apple Push Notifications service (APNs), нажать
   Configure. Выбрать окружение: Production для App Store и TestFlight, Sandbox для
   запуска из Xcode. Тип ключа: Topic Specific с bundle ID приложения, тогда ключ не
   годится для других приложений издателя. Если тема `.voip` в списке отдельная, выбрать
   и её. Подходит и Team Scoped.
3. Скачать `.p8`. Это можно сделать **только один раз**. Путь указать в `apns.key_file`.
4. Key ID показан на странице ключа, он идёт в `apns.key_id`. Team ID показан в разделе
   Membership details, он идёт в `apns.team_id`.

Для сборок из Xcode нужен второй шлюз с `environment = "sandbox"`, своим файлом отзывов
и своим ключом: токены двух окружений не взаимозаменяемы.

В самом приложении (задача 2.3) понадобятся возможности Push Notifications и Background
Modes: Voice over IP и Remote notifications.

## Чего нельзя делать с ключами

Ни один из файлов (`gateway.key`, JSON сервисного аккаунта, `.p8`) не попадает в
репозиторий, CI, приложение и переписку. При утечке:

- JSON: удалить ключ в Google Cloud Console и создать новый;
- `.p8`: отозвать ключ в Apple Developer, создать новый, перезапустить шлюз;
- `gateway.key`: см. «Замена ключа шлюза».

## Проверка с настоящими сервисами

Когда появятся ключи, проверить:

1. Пуш о сообщении и о звонке доходит до телефона с выключенным экраном.
2. После удаления приложения шлюз отвечает `403`, а не ошибкой сервиса.
3. Имя сервисного аккаунта и роль достаточны: в журнале нет `does not accept`.
4. Ключ Apple подходит и для обычных пушей, и для темы `.voip`.
5. Соединение с Apple переживает несколько часов простоя.

## Протокол

Типы запросов и разбор ответов лежат в `crates/push`. Тело двоичное (postcard), не длиннее
1089 байт (`MAX_REQUEST_LEN`).

| Запрос | Тело |
|---|---|
| `POST /v1/wake` | `WakeRequest`: вид (сообщение или звонок) и разрешение |
| `POST /v1/revoke` | `RevokeRequest`: ключ отзыва |

| Ответ | Смысл |
|---|---|
| `204` | Google или Apple приняли пуш либо отзыв записан |
| `403` | Разрешение не действует и не заработает. Причина не сообщается |
| `429`, `503` | Повторить не раньше, чем через `Retry-After` секунд |
| `400`, `404`, `405`, `408`, `413` | Запрос составлен неверно |
