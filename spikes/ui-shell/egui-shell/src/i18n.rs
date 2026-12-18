//! Interface text in English and Russian.
//!
//! English text is written in the code and is its own key: `tr("Settings")`
//! returns the Russian line when Russian is on, and the English text when it
//! is off or a line has no translation yet. `trf` does the same for lines
//! with `{0}`, `{1}` placeholders. The language is process-wide and switches
//! at once, since every frame is drawn from scratch.
//!
//! Server data (room and people names, chat) is never translated.

use std::collections::HashMap;
use std::fmt::Display;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU8, Ordering};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    En,
    Ru,
}

impl Lang {
    /// Name in the settings file.
    pub fn code(self) -> &'static str {
        match self {
            Lang::En => "en",
            Lang::Ru => "ru",
        }
    }

    /// Reads a settings code or a system locale such as `ru-RU` or `en_US`.
    pub fn from_code(code: &str) -> Option<Self> {
        let base = code.split(['-', '_', '.']).next()?.to_ascii_lowercase();
        match base.as_str() {
            "en" => Some(Lang::En),
            "ru" => Some(Lang::Ru),
            _ => None,
        }
    }

    /// The language's own name, the same in every interface language.
    pub fn native_name(self) -> &'static str {
        match self {
            Lang::En => "English",
            Lang::Ru => "Русский",
        }
    }
}

static CURRENT: AtomicU8 = AtomicU8::new(0);

pub fn set(lang: Lang) {
    CURRENT.store(lang as u8, Ordering::Relaxed);
}

pub fn current() -> Lang {
    if CURRENT.load(Ordering::Relaxed) == Lang::Ru as u8 {
        Lang::Ru
    } else {
        Lang::En
    }
}

/// The computer's interface language: Russian if it is Russian, otherwise
/// English.
pub fn system() -> Lang {
    sys_locale::get_locale()
        .and_then(|l| Lang::from_code(&l))
        .unwrap_or(Lang::En)
}

/// `en` in the current language.
pub fn tr(en: &str) -> &str {
    translate(current(), en)
}

/// `en` in `lang`; English when there is no translation.
pub fn translate(lang: Lang, en: &str) -> &str {
    match lang {
        Lang::En => en,
        Lang::Ru => russian().get(en).copied().unwrap_or(en),
    }
}

/// `tr` for a line with `{0}`, `{1}`... placeholders. Arguments are put in
/// once, left to right, so text inside an argument is never read as a
/// placeholder.
pub fn trf(en: &str, args: &[&dyn Display]) -> String {
    fill(tr(en), args)
}

fn fill(template: &str, args: &[&dyn Display]) -> String {
    let mut out = String::with_capacity(template.len() + 16);
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let arg = after.find('}').and_then(|close| {
            let n: usize = after[..close].parse().ok()?;
            Some((args.get(n)?, close))
        });
        match arg {
            Some((value, close)) => {
                out.push_str(&value.to_string());
                rest = &after[close + 1..];
            }
            None => {
                out.push('{');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// A message made earlier with `tr`/`trf` and kept on screen (a failed
/// connect, why a session ended), shown again in the current language. It
/// may have been made in either language. Lines with at most one `{0}` are
/// recognised; anything else is shown as it is.
pub fn retranslate(text: &str) -> String {
    retranslate_in(current(), text)
}

fn retranslate_in(lang: Lang, text: &str) -> String {
    if let Some(en) = english_of(text) {
        return translate(lang, en).to_string();
    }
    for (en, ru) in RU {
        if en.matches("{0}").count() != 1 || en.contains("{1}") {
            continue;
        }
        for template in [*en, *ru] {
            if let Some(arg) = template_arg(template, text) {
                return fill(translate(lang, en), &[&arg]);
            }
        }
    }
    text.to_string()
}

/// The English key whose English or Russian line is exactly `text`.
fn english_of(text: &str) -> Option<&'static str> {
    static BACK: OnceLock<HashMap<&'static str, &'static str>> = OnceLock::new();
    if let Some((en, _)) = russian().get_key_value(text) {
        return Some(en);
    }
    BACK.get_or_init(|| RU.iter().map(|(en, ru)| (*ru, *en)).collect())
        .get(text)
        .copied()
}

/// The text standing for `{0}` when `text` is `template` filled in.
fn template_arg<'a>(template: &str, text: &'a str) -> Option<&'a str> {
    let (before, after) = template.split_once("{0}")?;
    let middle = text.strip_prefix(before)?.strip_suffix(after)?;
    (!middle.is_empty()).then_some(middle)
}

/// "1 person", "5 people". `many` is the key for the Russian forms.
pub fn count(n: usize, one: &str, many: &str) -> String {
    match current() {
        Lang::Ru => {
            let forms = RU_COUNTS
                .iter()
                .find(|(key, _)| *key == many)
                .map_or([many; 3], |(_, f)| *f);
            format!("{n} {}", forms[russian_form(n)])
        }
        Lang::En if n == 1 => format!("1 {one}"),
        Lang::En => format!("{n} {many}"),
    }
}

/// 0: 1, 21, 101...; 1: 2-4, 22-24...; 2: everything else (5-20, 25...).
fn russian_form(n: usize) -> usize {
    let (tens, ones) = (n % 100, n % 10);
    if ones == 1 && tens != 11 {
        0
    } else if (2..=4).contains(&ones) && !(12..=14).contains(&tens) {
        1
    } else {
        2
    }
}

fn russian() -> &'static HashMap<&'static str, &'static str> {
    static MAP: OnceLock<HashMap<&'static str, &'static str>> = OnceLock::new();
    MAP.get_or_init(|| RU.iter().copied().collect())
}

const RU_COUNTS: &[(&str, [&str; 3])] = &[("people", ["человек", "человека", "человек"])];

/// English -> Russian. Keep hints short: tooltips are 300 points wide.
#[rustfmt::skip]
const RU: &[(&str, &str)] = &[
    ("Custom role", "Своя роль"),
    ("Move participants", "Перемещать участников"),
    ("Kick participants", "Выгонять участников"),
    ("Mute and deafen participants", "Отключать микрофон и звук участников"),
    ("Delete other people's messages in rooms you can access. Own messages can always be deleted.", "Позволяет удалять чужие сообщения в доступных комнатах. Свои сообщения можно удалять без этого права."),
    ("Roles and permissions", "Роли и права доступа"),
    ("Voice isolation", "Изоляция голоса"),
    ("Studio", "Студия"),
    ("Custom", "Пользовательский"),
    ("Input profile", "Профиль ввода"),
    ("Adaptive noise suppression", "Адаптивное шумоподавление"),
    ("Roles follow the saved profile across reconnects.", "При повторном входе с тем же профилем роль восстановится автоматически."),
    ("Automatic gain control", "Автоматическая регулировка усиления"),
    ("Reduces background noise and levels speech.", "Уменьшает фоновый шум и выравнивает громкость речи."),
    ("Uses your manual microphone level without noise suppression.", "Только ручная громкость микрофона, без шумоподавления."),
    ("Create and edit roles", "Создать или изменить роли"),
    ("Standard roles", "Стандартные роли"),
    ("Full moderation includes bans and deleting other people's messages.", "Полная модерация включает баны и удаление чужих сообщений."),
    ("Remember this profile as owner", "Запомнить этот профиль владельца"),
    ("Revoke automatic owner login", "Отозвать автоматический вход владельца"),
    ("Anyone with a copy of this profile will also have owner access.", "Все копии этого профиля получат права владельца."),
    ("Groups and privilege keys", "Группы и ключи привилегий"),
    ("Redeem key", "Активировать ключ"),
    ("One-time privilege key", "Одноразовый ключ привилегий"),
    ("Create group", "Создать группу"),
    ("Server group", "Серверная группа"),
    ("Channel group", "Группа комнаты"),
    ("Create and enter manager rooms", "Создавать комнаты и входить в комнаты управляющих"),
    ("Moderate across the server", "Модерировать весь сервер"),
    ("Together these rights grant administrator access.", "Оба права вместе дают доступ администратора."),
    ("Enter restricted rooms", "Входить в комнаты с ограничением по роли"),
    ("Speak in restricted rooms", "Говорить в комнатах с ограничением по роли"),
    ("Include subrooms", "Включая подкомнаты"),
    ("Copy new key", "Скопировать новый ключ"),
    ("Issue a one-time key", "Создать одноразовый ключ"),
    ("Revoke key", "Отозвать ключ"),
    ("Remove from group", "Убрать из группы"),
    ("Add to group", "Добавить в группу"),
    ("Delete this group and revoke its keys", "Удалить группу и отозвать её ключи"),
    ("Confirm deletion", "Подтвердить удаление"),
    ("Group changes saved", "Изменения групп сохранены"),
    ("No groups assigned", "Группы пока не назначены"),
    ("Changing permissions revokes unused keys.", "При изменении прав неиспользованные ключи отзываются."),
    ("Only this window shows the new key. Give it privately to one person.", "Новый ключ виден только в этом окне. Передайте его лично одному человеку."),
    ("Use the same profile to keep these rights on rejoin.", "При следующем входе с тем же профилем права восстановятся."),
    ("Setting a direct role removes server group memberships.", "Назначение роли напрямую исключает участника из серверных групп."),
    ("Roles granted during this visit will expire when you leave.", "Выданные сейчас роли будут действовать только до выхода."),
    ("Transfer my profile", "Перенести мой профиль"),
    ("Use the same server address or invitation on both computers. Keep the code and password private.", "На обоих компьютерах укажите тот же адрес сервера или приглашение. Храните код и пароль в тайне."),
    ("Transfer password (12+ characters)", "Пароль переноса (от 12 символов)"),
    ("Paste the encrypted code here", "Вставьте сюда зашифрованный код"),
    ("Copy profile code", "Скопировать код профиля"),
    ("Import profile", "Импортировать профиль"),
    ("Replace the saved profile for this server", "Заменить сохранённый профиль этого сервера"),
    ("Choose a transfer password with at least 12 characters.", "Задайте пароль переноса длиной от 12 символов."),
    ("Profile code copied. Use it with this password on your other computer.", "Код скопирован. На другом компьютере введите его и тот же пароль переноса."),
    ("Connect to this server once before exporting.", "Перед экспортом подключитесь к этому серверу хотя бы один раз."),
    ("Check the transfer password, code and server.", "Проверьте пароль переноса, код и выбранный сервер."),
    ("Profile imported. Disconnect on the other computer before joining.", "Профиль импортирован. Перед входом отключитесь на другом компьютере."),
    ("Confirm replacement or export your current profile first.", "Подтвердите замену или сначала экспортируйте текущий профиль."),
    ("Could not read or save the profile.", "Не удалось прочитать или сохранить профиль."),
    ("Stop test", "Остановить проверку"),
    ("Speak and watch the bar. Speech should pass the mark, silence should stay below it.", "Говорите и следите за полосой. Речь должна заходить за отметку, тишина — оставаться ниже."),
    ("Microphone test failed: {0}", "Проверка микрофона не удалась: {0}"),
    ("Test finished.", "Проверка закончена."),
    ("Voice activity would send this.", "Активация голосом это передаст."),
    ("Below the voice activity mark.", "Ниже порога активации голосом."),
    ("Click or drag to move the mark.", "Нажмите или перетащите, чтобы сдвинуть отметку."),
    ("Mic sensitivity", "Чувствительность микрофона"),
    ("Mic volume", "Громкость микрофона"),
    ("How loud your voice is for others. Above 100% boosts a quiet mic.", "Насколько громко вас слышат другие. Выше 100% усиливает тихий микрофон."),
    ("Higher: quieter sounds open the mic. Lower: only loud speech does. Use Test microphone to check.", "Выше — микрофон включают и тихие звуки. Ниже — только громкая речь. Проверьте кнопкой «Проверить микрофон»."),
    ("Used with voice activity.", "Работает при активации голосом."),
    ("Mic opens above {0} dB.", "Микрофон включается выше {0} дБ."),
    ("Test headphones", "Проверить наушники"),
    ("Plays a short tone in the left ear, then the right, then both.", "Короткий сигнал: в левом ухе, потом в правом, потом в обоих."),
    ("Hear yourself", "Услышать себя"),
    ("Records 3 seconds from the microphone and plays them back.", "Записывает 3 секунды с микрофона и проигрывает их."),
    ("Stop", "Стоп"),
    ("Sound check failed: {0}", "Проверка звука не удалась: {0}"),
    ("Starting…", "Запуск…"),
    ("Left ear…", "Левое ухо…"),
    ("Right ear…", "Правое ухо…"),
    ("Both ears…", "Оба уха…"),
    ("Recording, say something…", "Запись, скажите что-нибудь…"),
    ("Playing back…", "Воспроизведение…"),
    ("Done. Did you hear left, right, then both?", "Готово. Было слышно слева, справа, потом в обоих?"),
    ("Done. That is how others hear you.", "Готово. Так вас слышат другие."),
    ("Your volume is at 0%, so the check is silent.", "Громкость на 0%, поэтому проверку не слышно."),
    // ---- top bar and start screen
    ("No server", "Нет сервера"),
    ("Settings", "Настройки"),
    ("Language, interface size, text size and keys", "Язык, масштаб, размер текста и клавиши"),
    ("Not connected", "Не подключено"),
    ("DEMO", "ДЕМО"),
    ("Made-up club with test people. Exit it from the server menu.", "Вымышленный клуб с тестовыми людьми. Выход — в меню сервера."),
    ("Server: invite, saved servers, disconnect", "Сервер: приглашение, сохранённые серверы, отключение"),
    ("Members", "Участники"),
    ("Show or hide everyone on the server", "Показать или скрыть всех на сервере"),
    ("Make the window wider to see the member list", "Расширьте окно, чтобы увидеть список участников"),
    ("Connected", "Подключено"),
    ("Disconnected", "Отключено"),
    ("Demo role: {0}", "Роль в демо: {0}"),
    ("Pick another role on the start screen: exit the demo from the server menu", "Другую роль можно выбрать на стартовом экране: выйдите из демо через меню сервера"),
    ("Your role: {0}", "Ваша роль: {0}"),
    ("Given by the server owner", "Назначает владелец сервера"),
    ("Welcome to Club Voice", "Добро пожаловать в Club Voice"),
    ("CONNECT TO A SERVER", "ПОДКЛЮЧЕНИЕ К СЕРВЕРУ"),
    ("Server address", "Адрес сервера"),
    ("192.168.1.20:40772 or an invite link", "192.168.1.20:40772 или ссылка-приглашение"),
    ("An invite link (club-voice://...) also opens its room after you connect.", "Ссылка-приглашение (club-voice://...) после подключения откроет свою комнату."),
    ("Server name (optional)", "Название сервера (необязательно)"),
    ("Shown instead of the address", "Показывается вместо адреса"),
    ("Your name", "Ваше имя"),
    ("How others see you", "Так вас увидят другие"),
    ("Server password", "Пароль сервера"),
    ("Server password (optional)", "Пароль сервера (если требуется)"),
    ("More connection options", "Дополнительные параметры подключения"),
    ("From the server owner", "Узнайте у владельца сервера"),
    ("Certificate or invitation (private server)", "Сертификат или приглашение (частный сервер)"),
    ("Drop club-voice.der or a .cvjoin file here", "Перетащите сюда club-voice.der или файл .cvjoin"),
    ("A private server proves who it is with this file. Leave empty for a hosted server with a public certificate.", "Этим файлом частный сервер подтверждает, что он настоящий. Для сервера с публичным сертификатом оставьте пустым."),
    ("Connecting...", "Подключение..."),
    ("Enter the server address", "Введите адрес сервера"),
    ("Enter your name (up to 48 bytes)", "Введите имя (до 48 байт)"),
    ("The server password has 16 to 128 characters", "Пароль сервера — от 16 до 128 символов"),
    ("Connect", "Подключиться"),
    ("Cancel", "Отмена"),
    ("The server checks its certificate before your password is sent.", "Сертификат сервера проверяется до того, как будет отправлен пароль."),
    ("Or look around first", "Или сначала осмотритесь"),
    ("The demo is a made-up club with test people in rooms. Try the menus, passwords and moderation. Nothing leaves your PC.", "Демо — вымышленный клуб с тестовыми людьми в комнатах. Попробуйте меню, пароли и модерацию. Ничего не уходит с вашего компьютера."),
    ("See the demo as", "Открыть демо как"),
    ("Open demo", "Открыть демо"),
    // ---- room tree
    ("ROOMS", "КОМНАТЫ"),
    ("Connect to a server to see its rooms and who is in them.", "Подключитесь к серверу, чтобы увидеть его комнаты и кто в них."),
    ("Loading rooms...", "Загрузка комнат..."),
    ("+  Temporary room", "+  Временная комната"),
    ("A room for you and your friends. It closes 5 minutes after the last person leaves.", "Комната для вас и друзей. Закроется через 5 минут после ухода последнего человека."),
    ("{0}'s room", "Комната {0}"),
    ("Expand", "Развернуть"),
    ("Collapse", "Свернуть"),
    ("Double-click to join. Right-click for options.", "Двойной щелчок — войти. Правый щелчок — действия."),
    ("Password", "Пароль"),
    ("Asks for a password to join", "Для входа нужен пароль"),
    ("Temporary", "Временная"),
    ("Made by a player. Closes 5 minutes after the last person leaves.", "Создана игроком. Закроется через 5 минут после ухода последнего человека."),
    ("Managers", "Менеджеры"),
    ("Only room managers can enter", "Входить могут только менеджеры комнат"),
    ("Listen only", "Только слушать"),
    ("Only room managers can talk here", "Говорить здесь могут только менеджеры комнат"),
    ("Room options", "Действия с комнатой"),
    ("you", "вы"),
    ("Click for volume and options", "Щёлкните для громкости и действий"),
    ("muted for you", "заглушён для вас"),
    // ---- center: room chat and private messages
    ("Disconnected from {0}", "Отключено от сервера {0}"),
    ("Back to start", "На стартовый экран"),
    ("Reconnect", "Переподключиться"),
    ("You left the server. Nobody can hear you.", "Вы вышли с сервера. Вас никто не слышит."),
    ("Listening", "Слушаете"),
    ("You can talk", "Можно говорить"),
    ("No messages in this room yet.", "В этой комнате пока нет сообщений."),
    ("No saved messages in this room.", "В этой комнате нет сохранённых сообщений."),
    ("Sending...", "Отправка..."),
    ("Message this room", "Сообщение в комнату"),
    ("Room chat", "Чат комнаты"),
    ("Offline", "Не в сети"),
    ("New private message", "Новое личное сообщение"),
    ("Private conversation", "Личная переписка"),
    ("Close the conversation with {0}", "Закрыть переписку: {0}"),
    ("{0} · in {1}", "{0} · комната {1}"),
    ("in {0}", "в {0}"),
    ("Private", "Лично"),
    ("Only you and this person see these messages", "Эти сообщения видите только вы и собеседник"),
    ("them", "собеседник"),
    ("This is the start of your private conversation with {0}.", "Начало личной переписки. Собеседник: {0}."),
    ("Demo: messages stay in this window. The v5 server has no private messages yet.", "Демо: сообщения остаются в этом окне. На сервере v5 личных сообщений пока нет."),
    ("Message {0}", "Личное сообщение: {0}"),
    ("They left the server. You cannot message them now.", "Собеседник ушёл с сервера. Написать ему сейчас нельзя."),
    ("You", "Вы"),
    ("now", "сейчас"),
    // ---- member list
    ("MEMBERS · {0}", "УЧАСТНИКИ · {0}"),
    ("Find a person", "Найти человека"),
    ("Nobody with that name.", "Никого с таким именем."),
    ("{0} (you)", "{0} (вы)"),
    ("New private message. Double-click to read it.", "Новое личное сообщение. Двойной щелчок — прочитать."),
    ("Click for options. Double-click to send a message.", "Щелчок — действия. Двойной щелчок — написать сообщение."),
    ("OWNER", "ВЛАДЕЛЕЦ"),
    ("MODERATORS", "МОДЕРАТОРЫ"),
    ("ROOM MANAGERS", "МЕНЕДЖЕРЫ КОМНАТ"),
    ("MEMBERS", "УЧАСТНИКИ"),
    ("Nobody here", "Никого нет"),
    // ---- call bar
    ("Voice unavailable", "Голос недоступен"),
    ("Starting voice...", "Запуск голоса..."),
    ("Voice connected", "Голос подключён"),
    ("Playing through {0}", "Звук идёт через {0}"),
    ("Mic...", "Микр. ..."),
    ("Mic on", "Микр. вкл"),
    ("Mic off", "Микр. выкл"),
    ("Only room managers can talk in this room", "В этой комнате говорить могут только менеджеры"),
    ("You joined as listener. Turning the mic on makes you a speaker.", "Вы вошли слушателем. Если включить микрофон, вы станете говорящим."),
    ("Sound on", "Звук вкл"),
    ("Sound off", "Звук выкл"),
    ("Push to talk · talking", "Режим рации · говорите"),
    ("Push to talk · hold {0}", "Режим рации · держите {0}"),
    ("Voice activity", "Активация голосом"),
    ("Devices", "Устройства"),
    ("Leave room", "Выйти из комнаты"),
    ("You are in the Lobby", "Вы в лобби"),
    ("Go back to the Lobby", "Вернуться в лобби"),
    // ---- participant menu
    ("Already in your room", "Уже в вашей комнате"),
    ("The server cannot deliver invitations yet. Use Copy invite in the room menu.", "Сервер пока не доставляет приглашения. Используйте «Скопировать приглашение» в меню комнаты."),
    ("Invite to your room", "Пригласить в свою комнату"),
    ("Asks them to come to the room you are in", "Позовёт человека в комнату, где вы сейчас"),
    ("This server has no private messages yet", "На этом сервере пока нет личных сообщений"),
    ("Send message", "Написать сообщение"),
    ("Private: only you and {0} see it", "Лично: видите только вы и {0}"),
    ("Only for you", "Только для вас"),
    ("Volume", "Громкость"),
    ("Changes how loud {0} is for you only.", "{0}: громкость меняется только для вас."),
    ("Reset to 100%", "Сбросить до 100%"),
    ("Already at 100%", "Уже 100%"),
    ("Don't hear {0}", "Не слышать: {0}"),
    ("They are not told and can still hear you.", "Человек об этом не узнает и по-прежнему слышит вас."),
    ("Moderation", "Модерация"),
    ("Nobody can move or disconnect the owner", "Владельца нельзя переместить или отключить"),
    ("Moderators can act only on members and room managers", "Модераторы действуют только на участников и менеджеров комнат"),
    ("Move to room (choose below)", "Переместить в комнату (выберите ниже)"),
    ("Move to room...", "Переместить в комнату..."),
    ("Pick the room to put them in", "Выберите, в какую комнату"),
    ("Already there", "Уже там"),
    ("Disconnect from server...", "Отключить от сервера..."),
    ("Asks first. They can reconnect.", "С подтверждением. Человек сможет вернуться."),
    // ---- room menu
    ("Join...", "Войти..."),
    ("Join", "Войти"),
    ("Asks for the room password", "Спросит пароль комнаты"),
    ("Talk and listen here", "Говорить и слушать здесь"),
    ("Join as listener", "Войти слушателем"),
    ("Your mic stays off in this room", "Микрофон в этой комнате останется выключен"),
    ("Copy invite to this room", "Скопировать приглашение в комнату"),
    ("A link that opens this room on this server", "Ссылка, которая откроет эту комнату на этом сервере"),
    ("Temporary: closes 5 minutes after the last person leaves.", "Временная: закроется через 5 минут после ухода последнего человека."),
    ("Manage room", "Управление комнатой"),
    ("Create subroom...", "Создать подкомнату..."),
    ("Rename and access...", "Название и доступ..."),
    ("Change password...", "Сменить пароль..."),
    ("Not in this test build yet", "В этой тестовой сборке пока нет"),
    ("Only the owner can delete rooms", "Удалять комнаты может только владелец"),
    ("Built-in room: Lobby, Team A and Team B always stay", "Встроенная комната: Lobby, Team A и Team B остаются всегда"),
    ("Delete its subrooms first", "Сначала удалите её подкомнаты"),
    ("Move everyone out first", "Сначала выведите всех из комнаты"),
    ("Delete room...", "Удалить комнату..."),
    ("Asks first. Cannot be undone.", "С подтверждением. Отменить нельзя."),
    // ---- server menu
    ("Private server", "Частный сервер"),
    ("Hosted server", "Сервер с публичным сертификатом"),
    ("Copy address", "Скопировать адрес"),
    ("Friends also need the server password", "Друзьям нужен ещё и пароль сервера"),
    ("Disconnect", "Отключиться"),
    ("Asks first. You leave voice and chat.", "С подтверждением. Вы выйдете из голоса и чата."),
    ("Copy invite", "Скопировать приглашение"),
    ("Server address for friends on this network", "Адрес сервера для друзей в этой сети"),
    ("Saved servers", "Сохранённые серверы"),
    ("{0} (connected)", "{0} (подключено)"),
    ("You are connected to it", "Вы к нему подключены"),
    ("Home LAN", "Домашняя сеть"),
    ("Add server...", "Добавить сервер..."),
    ("Demo", "Демо"),
    ("Exit demo", "Выйти из демо"),
    ("Back to the start screen. The test people go away.", "Назад на стартовый экран. Тестовые люди исчезнут."),
    // ---- settings, keys, scale
    ("Language", "Язык"),
    ("Language of menus and messages. System follows your computer.", "Язык меню и сообщений. «Системный» — как на компьютере."),
    ("System ({0})", "Системный ({0})"),
    ("Close", "Закрыть"),
    ("Appearance", "Внешний вид"),
    ("Save internet .cvjoin without password", "Сохранить .cvjoin для интернета без пароля"),
    ("Shortcuts also work when minimized. Esc cancels a binding and Backspace clears it.", "Клавиши работают и при свёрнутом окне. Esc отменяет назначение, Backspace очищает его."),
    ("The invitation is for another address. Drop it again or remove the file.", "Приглашение для другого адреса. Перетащите его заново или уберите файл."),
    ("Invalid guest link. Copy the full link from the host.", "Неверная гостевая ссылка. Скопируйте ссылку владельца целиком."),
    ("Guest certificate loaded", "Сертификат из приглашения загружен"),
    ("Invite friends", "Пригласить друзей"),
    ("Guest links include the server password. Share privately.", "В ссылке есть пароль сервера. Отправьте её лично друзьям."),
    ("Copy LAN link", "Скопировать ссылку для локальной сети"),
    ("Friends on the internet", "Друзья через интернет"),
    ("Forward UDP to {0}. Enter your public IPv4 and external port.", "Настройте проброс UDP на {0}. Укажите публичный IPv4 и внешний порт."),
    ("Public IPv4 or IPv4:port", "Публичный IPv4 или IPv4:порт"),
    ("Copy internet link", "Скопировать ссылку для интернета"),
    ("External access is unverified. If your ISP uses CGNAT, join a hosted server together.", "Доступ извне пока не проверен. При CGNAT у провайдера зайдите вместе на общий сервер."),
    ("Direct access requires a public IPv4 address and an open UDP port.", "Для прямого входа нужен публичный IPv4 и открытый UDP-порт."),
    ("Guest link copied.", "Гостевая ссылка скопирована."),
    ("Paste it into Server address and enter a nickname.", "Вставьте её в поле «Адрес сервера» и введите ник."),
    ("Could not create the guest link.", "Не удалось создать гостевую ссылку."),
    ("Sound", "Звук"),
    ("Keyboard shortcuts", "Горячие клавиши"),
    ("Connection", "Подключение"),
    ("Show the member list", "Показывать список участников"),
    ("Remember the last connection", "Запоминать последнее подключение"),
    ("Restore the server address, name and invitation when Club Voice opens. Passwords are never saved.", "При открытии Club Voice восстановит адрес сервера, имя и путь к приглашению. Пароли не сохраняются."),
    ("Restore default shortcuts", "Восстановить стандартные клавиши"),
    ("Reset audio levels", "Сбросить громкость и чувствительность"),
    ("Have a .cvjoin file? Drop it here to fill the server address.", "Перетащите файл .cvjoin сюда, чтобы заполнить адрес сервера."),
    ("Remove file", "Убрать файл"),
    ("Interface size", "Масштаб интерфейса"),
    ("Makes buttons, panels and their text bigger or smaller. You see a preview before it changes.", "Делает кнопки, панели и их текст крупнее или мельче. Перед изменением покажет предпросмотр."),
    ("Change...", "Изменить..."),
    ("Pick a size and preview it", "Выбрать размер и посмотреть"),
    ("Message text", "Текст сообщений"),
    ("Size of chat messages only. Names and buttons follow the interface size.", "Размер только сообщений чата. Имена и кнопки следуют масштабу интерфейса."),
    ("Reset", "Сброс"),
    ("Back to 14", "Вернуть 14"),
    ("Rotate to B after this round.", "После этого раунда идём на B."),
    ("Theme", "Тема"),
    ("Dark or light colours for the whole window.", "Тёмные или светлые цвета для всего окна."),
    ("Light", "Светлая"),
    ("Dark", "Тёмная"),
    ("Chat background", "Фон чата"),
    ("A faint pattern behind the chat. Messages stay on plain bubbles.", "Едва заметный узор за чатом. Сообщения остаются на однотонных пузырях."),
    ("Pattern", "Узор"),
    ("Voice", "Голос"),
    ("How loud everyone is for you.", "Громкость всех для вас."),
    ("How loud everyone is for you. Each person also has their own volume in their menu.", "Громкость всех для вас. У каждого человека есть и своя громкость в его меню."),
    ("Microphone, output and talk mode are under Devices in the bottom bar.", "Микрофон, вывод звука и режим речи — в «Устройствах» на нижней панели."),
    ("Keys", "Клавиши"),
    ("Not set", "Не задана"),
    ("Press a key...", "Нажмите клавишу..."),
    ("Click, then press the new key. Esc cancels, Backspace clears.", "Щёлкните и нажмите новую клавишу. Esc — отмена, Backspace — очистить."),
    ("Keys work while the Club Voice window is focused. Side mouse buttons go back and forward between chats.", "Клавиши работают, когда окно Club Voice активно. Боковые кнопки мыши переключают чаты назад и вперёд."),
    ("Push to talk (hold)", "Рация (удерживать)"),
    ("Mute or unmute mic", "Выкл/вкл микрофон"),
    ("Volume up", "Громче"),
    ("Volume down", "Тише"),
    ("Hold to talk when \"Push to talk\" is on.", "Держите, чтобы говорить, когда включён режим рации."),
    ("Turns your microphone off or on.", "Выключает или включает микрофон."),
    ("Everyone louder for you, 10% a press.", "Все громче для вас, на 10% за нажатие."),
    ("Everyone quieter for you, 10% a press.", "Все тише для вас, на 10% за нажатие."),
    ("Volume {0}%", "Громкость {0}%"),
    ("Pick a size. The preview shows it; the window changes when you press Save.", "Выберите размер. Он виден в предпросмотре; окно изменится после «Сохранить»."),
    ("Preview at {0}. Now: {1}.", "Предпросмотр: {0}. Сейчас: {1}."),
    ("Large sizes need a bigger window; it grows if needed.", "Крупным размерам нужно окно побольше; оно увеличится само."),
    ("Save", "Сохранить"),
    ("This is the size in use", "Этот размер уже выбран"),
    ("Default size", "Размер по умолчанию"),
    // ---- devices
    ("Voice devices", "Голосовые устройства"),
    ("Microphone", "Микрофон"),
    ("Output", "Вывод звука"),
    ("System default", "Системное по умолчанию"),
    ("USB headset microphone", "Микрофон USB-гарнитуры"),
    ("Webcam microphone", "Микрофон веб-камеры"),
    ("USB headset", "USB-гарнитура"),
    ("Speakers", "Динамики"),
    ("Test microphone", "Проверить микрофон"),
    ("Play test sound", "Тестовый звук"),
    ("Audio is not in this test build", "В этой тестовой сборке нет звука"),
    ("How you talk", "Как вы говорите"),
    ("Push to talk", "Режим рации"),
    ("Others hear you only while you hold the talk key. Best in loud rooms.", "Вас слышат, только пока вы держите клавишу. Лучше для шумных комнат."),
    ("Hold the talk key. Others hear you only while it is held.", "Держите клавишу рации. Вас слышат, только пока она нажата."),
    ("Your mic sends when you speak. Mute it with the mic button or its key.", "Микрофон передаёт звук, когда вы говорите. Выключается кнопкой микрофона или клавишей."),
    ("Your mic opens when you speak.", "Микрофон включается, когда вы говорите."),
    ("Device choices are shown only; audio comes in a later build.", "Выбор устройств только для вида; звук появится в следующей сборке."),
    ("Could not list devices: {0}", "Не удалось получить список устройств: {0}"),
    ("A new choice is used the next time you connect.", "Новый выбор заработает при следующем подключении."),
    // ---- dialogs
    ("Create a temporary room", "Создать временную комнату"),
    ("You move into it right away. It closes 5 minutes after the last person leaves.", "Вы сразу перейдёте в неё. Она закроется через 5 минут после ухода последнего человека."),
    ("Name", "Название"),
    ("Password (optional)", "Пароль (необязательно)"),
    ("Empty: anyone can join", "Пусто: войти может любой"),
    ("Hide", "Скрыть"),
    ("Show", "Показать"),
    ("A password has 16 to 128 characters.", "Пароль — от 16 до 128 символов."),
    ("Enter a name (up to 48 bytes)", "Введите название (до 48 байт)"),
    ("The password needs 16 to 128 characters, or leave it empty", "Нужен пароль от 16 до 128 символов или пустое поле"),
    ("Create", "Создать"),
    ("Join {0}", "Вход в комнату {0}"),
    ("This room asks for a password.", "Для входа в эту комнату нужен пароль."),
    ("Room password", "Пароль комнаты"),
    ("Test build password: {0}", "Пароль в тестовой сборке: {0}"),
    ("You join as listener. Your mic stays off.", "Вы войдёте слушателем. Микрофон останется выключен."),
    ("Disconnect {0}?", "Отключить от сервера: {0}?"),
    ("They leave the server now and can reconnect right away. This build has no bans.", "Человек сразу выйдет с сервера и сможет тут же вернуться. Банов в этой сборке нет."),
    ("Delete {0}?", "Удалить комнату {0}?"),
    ("The room and its chat are removed for everyone. This cannot be undone.", "Комната и её чат удалятся у всех. Отменить нельзя."),
    ("Delete room", "Удалить комнату"),
    ("Disconnect from {0}?", "Отключиться от сервера {0}?"),
    ("You leave voice and chat and return to the start screen.", "Вы выйдете из голоса и чата и вернётесь на стартовый экран."),
    // ---- notices
    ("You left the server.", "Вы вышли с сервера."),
    ("Message sent, but not saved.", "Сообщение отправлено, но не сохранено."),
    ("The server could not add it to the room history.", "Сервер не смог добавить его в историю комнаты."),
    ("Microphone unavailable. {0}", "Микрофон недоступен. {0}"),
    ("Voice unavailable. {0}", "Голос недоступен. {0}"),
    ("The server did not answer.", "Сервер не ответил."),
    ("Could not open the invited room: {0}.", "Не удалось открыть комнату из приглашения: {0}."),
    ("The invited room no longer exists.", "Комнаты из приглашения больше нет."),
    ("You are in the Lobby.", "Вы в лобби."),
    ("Joined {0} as listener.", "Вы вошли в комнату {0} слушателем."),
    ("Your mic stays off here.", "Микрофон здесь останется выключен."),
    ("Joined {0}.", "Вы вошли в комнату {0}."),
    ("Moved {0} to {1}.", "{0} перемещён(а) в комнату {1}."),
    ("{0} was disconnected.", "{0} отключён(а) от сервера."),
    ("Deleted {0}.", "Комната {0} удалена."),
    ("Created {0}.", "Комната {0} создана."),
    ("It closes 5 minutes after the last person leaves.", "Она закроется через 5 минут после ухода последнего человека."),
    ("You cannot create another temporary room now.", "Сейчас нельзя создать ещё одну временную комнату."),
    ("One per person at a time, and the server allows only a few. Leave your temporary room first.", "Не больше одной на человека, и всего на сервере их мало. Сначала выйдите из своей временной комнаты."),
    ("Check the name and password.", "Проверьте название и пароль."),
    ("Name up to 48 bytes; password empty or 16 to 128 characters.", "Название до 48 байт; пароль пустой или от 16 до 128 символов."),
    ("Invite to {0} copied.", "Приглашение в комнату {0} скопировано."),
    ("Paste it to a friend. They paste it into Server address; they still need the server password.", "Отправьте его другу: он вставит его в «Адрес сервера». Пароль сервера всё равно понадобится."),
    ("{0} joined your room.", "{0} теперь в вашей комнате."),
    ("{0} closed.", "Комната {0} закрыта."),
    ("Temporary rooms close 5 minutes after the last person leaves.", "Временные комнаты закрываются через 5 минут после ухода последнего человека."),
    ("Connected to {0}.", "Подключено к серверу {0}."),
    ("Invite copied.", "Приглашение скопировано."),
    ("Send it to a friend on the same network.", "Отправьте его другу в той же сети."),
    ("Invited {0} to {1}.", "{0} приглашён(а) в комнату {1}."),
    ("Demo: they accept in a moment.", "Демо: приглашение примут через мгновение."),
    ("Address copied.", "Адрес скопирован."),
    ("Friends also need the server password and, for a private server, its certificate or invitation.", "Друзьям нужен ещё пароль сервера, а для частного сервера — его сертификат или приглашение."),
    // ---- roles
    ("Member", "Участник"),
    ("Room manager", "Менеджер комнат"),
    ("Moderator", "Модератор"),
    ("Room manager and moderator", "Менеджер комнат и модератор"),
    ("Owner", "Владелец"),
    ("Manager", "Менеджер"),
    ("Mod", "Мод"),
    ("Manager, Mod", "Менеджер, мод"),
    // ---- why a room cannot be joined (model::join_blocker)
    ("You are already here", "Вы уже здесь"),
    ("The room is full", "Комната заполнена"),
    // ---- server error codes (model::error_text)
    ("Wrong room password.", "Неверный пароль комнаты."),
    ("Check it with the room owner and try again.", "Уточните его у владельца комнаты и попробуйте снова."),
    ("Only room managers can enter this room.", "Входить в эту комнату могут только менеджеры."),
    ("Ask a manager to move you in.", "Попросите менеджера переместить вас."),
    ("This room is full.", "Комната заполнена."),
    ("Try again when someone leaves.", "Попробуйте, когда кто-нибудь выйдет."),
    ("This room no longer exists.", "Этой комнаты больше нет."),
    ("The tree shows the current rooms.", "В списке слева — актуальные комнаты."),
    ("You cannot do that with your role.", "С вашей ролью так нельзя."),
    ("Your role may have changed. The tree shows the current state.", "Возможно, ваша роль изменилась. Список слева показывает текущее состояние."),
    ("The server is busy.", "Сервер занят."),
    ("Wait a moment and try again.", "Подождите немного и попробуйте снова."),
    ("Remove the subrooms first.", "Сначала удалите подкомнаты."),
    ("A room with subrooms cannot be deleted.", "Комнату с подкомнатами удалить нельзя."),
    ("That room cannot be placed there.", "Эту комнату нельзя туда поместить."),
    ("Choose another parent room.", "Выберите другую родительскую комнату."),
    ("The server has as many rooms as it allows.", "На сервере уже максимум комнат."),
    ("Delete a room you no longer need first.", "Сначала удалите ненужную комнату."),
    ("A room with that name already exists.", "Комната с таким названием уже есть."),
    ("Pick another name.", "Выберите другое название."),
    ("That person is no longer on the server.", "Этого человека уже нет на сервере."),
    ("The member list shows who is here now.", "Список участников показывает, кто здесь сейчас."),
    ("The server could not save this change.", "Сервер не смог сохранить изменение."),
    ("Try again later. If it repeats, tell the server owner.", "Попробуйте позже. Если повторится, сообщите владельцу сервера."),
    ("This room cannot be changed or deleted.", "Эту комнату нельзя изменить или удалить."),
    ("Lobby, Team A and Team B always stay.", "Lobby, Team A и Team B остаются всегда."),
    ("People are still in this room.", "В комнате ещё есть люди."),
    ("Move everyone out first.", "Сначала выведите всех из комнаты."),
    ("You are already connected from another window.", "Вы уже подключены из другого окна."),
    ("Close the other Club Voice window and reconnect.", "Закройте другое окно Club Voice и подключитесь снова."),
    ("The server has as many staff in that role as it allows.", "На сервере уже максимум людей с этой ролью."),
    ("Remove the role from someone else first.", "Сначала снимите роль с кого-то другого."),
    ("The server did not understand the request.", "Сервер не понял запрос."),
    ("Check that the app and the server are the same version.", "Проверьте, что у приложения и сервера одна версия."),
    ("The server refused the request ({0}).", "Сервер отклонил запрос ({0})."),
    ("Try again. If it repeats, report the code.", "Попробуйте снова. Если повторится, сообщите этот код."),
    // ---- connection (net.rs)
    ("Enter the server address, for example 192.168.1.20:40772.", "Введите адрес сервера, например 192.168.1.20:40772."),
    ("A message could not be sent.", "Не удалось отправить сообщение."),
    ("History is only available in your current room.", "История доступна только в вашей текущей комнате."),
    ("This room keeps no history.", "Эта комната не хранит историю."),
    ("The room changed or is gone. The message was not sent.", "Комната изменилась или исчезла. Сообщение не отправлено."),
    ("The server refused this message.", "Сервер отклонил это сообщение."),
    ("Delivery was not confirmed. Check the chat before sending again.", "Доставка не подтверждена. Проверьте чат, прежде чем отправлять снова."),
    ("Unreadable room list: {0}", "Не удалось прочитать список комнат: {0}"),
    ("Wrong server password. Ask the server owner for the current one.", "Неверный пароль сервера. Спросите актуальный у владельца сервера."),
    ("The server is full. Try again later.", "Сервер заполнен. Попробуйте позже."),
    ("Check your name (up to 48 bytes) and the server password (16 to 128 characters).", "Проверьте имя (до 48 байт) и пароль сервера (от 16 до 128 символов)."),
    ("Could not verify the server. Choose the server's certificate file or .cvjoin invitation, or check that it is current. The password was not sent.", "Не удалось проверить сервер. Выберите файл сертификата сервера или приглашение .cvjoin либо проверьте, что он актуален. Пароль не отправлялся."),
    ("The server did not answer. Check the address and that UDP port is open.", "Сервер не ответил. Для входа из другой сети нужен публичный адрес и проброс UDP. При CGNAT зайдите вместе на общий сервер."),
    ("Could not connect: {0}", "Не удалось подключиться: {0}"),
    ("The server stopped responding.", "Сервер перестал отвечать."),
    ("The connection ended: {0}", "Соединение прервано: {0}"),
    ("Could not open the file: {0}", "Не удалось открыть файл: {0}"),
    ("Not a valid invitation: {0}", "Это не приглашение Club Voice: {0}"),
    ("Could not read the file: {0}", "Не удалось прочитать файл: {0}"),
    ("This does not look like a server certificate (club-voice.der).", "Это не похоже на сертификат сервера (club-voice.der)."),
    // Server settings, own server, participant menu (2026-12-07).
    ("Or start your own server", "Или запустите свой сервер"),
    ("Your server", "Ваш сервер"),
    ("Your server stopped.", "Ваш сервер остановлен."),
    ("Rooms and chat are kept for the next start.", "Комнаты и чат сохранятся до следующего запуска."),
    ("Owner password not accepted: {0}", "Пароль владельца не принят: {0}"),
    ("You are the owner of this server.", "Вы владелец этого сервера."),
    ("Server settings are in the server menu.", "Управление сервером — в меню сервера."),
    ("Saved {0}.", "{0}: сохранено."),
    ("moderate", "модерировать"),
    ("manage rooms", "управлять комнатами"),
    ("{0} can now {1}.", "{0} теперь может {1}."),
    ("{0} can no longer {1}.", "{0} больше не может {1}."),
    ("Not saved in the demo.", "В демо это не сохраняется."),
    ("Connect to a server or start your own to manage rooms and roles.", "Подключитесь к серверу или запустите свой, чтобы управлять комнатами и ролями."),
    ("Owner password (optional)", "Пароль владельца (необязательно)"),
    ("Only for the server owner", "Только для владельца сервера"),
    ("Sent after you join to get owner rights. Never saved.", "Отправляется после входа, чтобы получить права владельца. Не сохраняется."),
    ("Your server is running at {0}.", "Ваш сервер работает на {0}."),
    ("Join it again", "Зайти снова"),
    ("Stop server", "Остановить сервер"),
    ("Runs a real server inside this app and joins you as its owner. Rooms, roles and chat are kept for the next start.", "Запускает настоящий сервер внутри приложения и подключает вас как владельца. Комнаты, роли и чат сохраняются до следующего запуска."),
    ("Only this computer", "Только этот компьютер"),
    ("Local network: invite another computer", "Локальная сеть: пригласить другой компьютер"),
    ("This computer's address", "Адрес этого компьютера"),
    ("Windows may ask to allow Club Voice on the network. Allow it for private networks.", "Windows может спросить разрешение для Club Voice в сети. Разрешите для частных сетей."),
    ("Enter this computer's local network address, such as 192.168.1.20", "Введите адрес этого компьютера в локальной сети, например 192.168.1.20"),
    ("Start server and join", "Запустить сервер и войти"),
    ("Participant volume", "Громкость участника"),
    ("Muted", "Заглушён"),
    ("Mute", "Заглушить"),
    ("Only for you: {0} is not told and can still hear you.", "Только у вас: {0} не узнает об этом и по-прежнему слышит вас."),
    ("Changes how loud {0} is for you only. Up to 200% needs an update of the voice library.", "Меняет громкость {0} только у вас. До 200% — после обновления голосовой библиотеки."),
    ("Needs server support. Requested from the server team.", "Нужна поддержка сервера. Запрошено у серверной группы."),
    ("Server mute", "Серверный мут"),
    ("Nobody on the server hears them until you lift it", "Никто на сервере не слышит его, пока мут не снят"),
    ("Ban...", "Забанить..."),
    ("For a time or for good, with a reason", "На время или навсегда, с причиной"),
    ("Server settings...", "Управление сервером..."),
    ("Rooms, room access and roles", "Комнаты, доступ и роли"),
    ("Copy invitation file path", "Скопировать путь к приглашению"),
    ("Send this .cvjoin file to the other computer", "Передайте этот файл .cvjoin на другой компьютер"),
    ("Invitation path copied.", "Путь к приглашению скопирован."),
    ("The other computer opens the file in Club Voice and enters the server password.", "На другом компьютере откройте файл в Club Voice и введите пароль сервера."),
    ("Copy server password", "Скопировать пароль сервера"),
    ("Others need it to join", "Он нужен остальным для входа"),
    ("Server password copied.", "Пароль сервера скопирован."),
    ("Everyone is disconnected. Rooms and chat are kept.", "Все отключатся. Комнаты и чат сохранятся."),
    ("Server settings", "Управление сервером"),
    ("Rooms", "Комнаты"),
    ("People and roles", "Люди и роли"),
    ("Bans", "Баны"),
    ("Moderation log", "Журнал модерации"),
    ("Bans need server support.", "Для банов нужна поддержка сервера."),
    ("Temporary and permanent bans with a reason, the ban list and lifting a ban are requested from the server team. Until then, Disconnect from server lets the person come back at once.", "Временные и бессрочные баны с причиной, список банов и снятие бана запрошены у серверной группы. Пока что после «Отключить от сервера» человек может сразу вернуться."),
    ("The moderation log needs server support.", "Для журнала модерации нужна поддержка сервера."),
    ("The server already records moves, disconnects and role changes in its folder. Reading them here needs a new server request.", "Сервер уже записывает перемещения, отключения и смену ролей в своей папке. Чтобы читать их здесь, нужен новый запрос к серверу."),
    ("Only room managers and the owner", "Только управляющие комнатами и владелец"),
    ("New room", "Новая комната"),
    ("Order follows creation. Moving rooms up and down needs server support.", "Порядок — по времени создания. Чтобы двигать комнаты выше и ниже, нужна поддержка сервера."),
    ("managers speak", "говорят управляющие"),
    ("temporary", "временная"),
    ("Only the owner", "Только владелец"),
    ("Built-in and temporary rooms stay as they are", "Встроенные и временные комнаты не меняются"),
    ("Delete", "Удалить"),
    ("Edit", "Изменить"),
    ("Add subroom", "Подкомната"),
    ("Tick what each person may do. The server keeps it for their computer and restores it when they come back.", "Отметьте, что может каждый. Сервер запоминает это для компьютера человека и восстанавливает при возвращении."),
    ("Only the owner can change roles.", "Роли меняет только владелец."),
    ("Person", "Человек"),
    ("Role", "Роль"),
    ("Manage rooms", "Управлять комнатами"),
    ("Moderate", "Модерировать"),
    ("The owner can do everything", "Владельцу можно всё"),
    ("Create role...", "Создать роль..."),
    ("Custom roles with their own rights need server support. Today the server knows: member, room manager, moderator and owner.", "Для своих ролей с правами нужна поддержка сервера. Сейчас сервер знает: участник, управляющий комнатами, модератор и владелец."),
    ("Edit room", "Изменить комнату"),
    ("New subroom", "Новая подкомната"),
    ("Inside", "Внутри"),
    ("Top level", "Верхний уровень"),
    ("Who can enter", "Кто может войти"),
    ("Set a new password", "Задать новый пароль"),
    ("16 to 128 characters", "От 16 до 128 символов"),
    ("The current password stays.", "Текущий пароль останется."),
    ("Only room managers and the owner can speak", "Говорить могут только управляющие комнатами и владелец"),
    ("Could not prepare the server folder {0}: {1}", "Не удалось подготовить папку сервера {0}: {1}"),
    ("The server did not start: {0}", "Сервер не запустился: {0}"),
    ("Open to all", "Открыта"),
    ("By password", "По паролю"),
    ("By role", "По роли"),
    ("By role and password", "По роли и паролю"),
    ("Anyone on the server can come in", "Войти может любой на сервере"),
    ("Anyone who knows the room password", "Любой, кто знает пароль комнаты"),
    ("Only room managers and the owner, with the password", "Только управляющие комнатами и владелец, с паролем"),
    ("Enter a room name (up to 48 bytes)", "Введите название комнаты (до 48 байт)"),
    ("Enter the room password", "Введите пароль комнаты"),
    ("A room password has 16 to 128 characters", "Пароль комнаты — от 16 до 128 символов"),
    ("Audio devices are available outside the demo.", "Аудиоустройства доступны вне деморежима."),
    ("Connection sounds", "Звуки подключения"),
    ("Refresh audio devices", "Обновить список устройств"),
    ("Finding audio devices...", "Поиск аудиоустройств…"),
    ("Device unplugged. Using system default.", "Устройство отключено. Используется системное."),
    ("Server deafen", "Отключить звук входящих голосов"),
    ("Server voice settings updated.", "Настройки голоса на сервере обновлены."),
    ("Participant banned.", "Участник заблокирован."),
    ("Ban lifted.", "Бан снят."),
    ("Moderators can act only on regular members", "Модераторы могут управлять только обычными участниками"),
    ("Unavailable on this server", "Недоступно на этом сервере"),
    ("The server is busy. Try again.", "Сервер занят. Попробуйте ещё раз."),
    ("Ban list unavailable for this account or server.", "Список банов недоступен для этой учётной записи или на этом сервере."),
    ("No active bans.", "Действующих банов нет."),
    ("Lift ban", "Снять бан"),
    ("Refresh", "Обновить"),
    ("Expires {0}", "Истекает {0}"),
    ("Permanent", "Бессрочно"),
    ("Next page", "Следующая страница"),
    ("Ban {0}?", "Забанить {0}?"),
    ("Reason", "Причина"),
    ("Duration", "Срок"),
    ("1 hour", "1 час"),
    ("1 day", "1 день"),
    ("7 days", "7 дней"),
    ("Ban participant", "Забанить участника"),
    ("They leave the server now and can reconnect right away.", "Участник отключится от сервера и сможет сразу вернуться."),
    ("Audio output unavailable. {0}", "Воспроизведение звука недоступно. {0}"),
    ("User", "Пользователь"),
    ("Admin", "Админ"),
    ("Legacy room manager", "Менеджер комнат (старые права)"),
    ("Role updated for {0}.", "Роль участника {0} обновлена."),
    ("Mute for me", "Заглушить"),
    ("Toggle sound", "Включить или выключить звук"),
    ("Turns incoming sound off or on.", "Включает или выключает входящий звук."),
    ("Interface sounds", "Звуки интерфейса"),
    ("Open Club Voice", "Открыть Club Voice"),
    ("Quit Club Voice", "Выйти из Club Voice"),
    ("Sound settings", "Настройки звука"),
    ("Microphone level", "Уровень микрофона"),
    ("Enable your mic or start a test to see the level.", "Включите микрофон или запустите проверку, чтобы увидеть уровень."),
    ("Threshold {0} dBFS", "Порог {0} дБFS"),
    ("Choose a key supported by Windows background shortcuts.", "Выберите клавишу, которая работает в фоне Windows."),
    ("Roles", "Роли"),
    ("People", "Люди"),
    ("Message deleted.", "Сообщение удалено."),
    ("Demo: kept until you leave the demo.", "Демо: сохранится, пока вы не выйдете из демо."),
    ("Try again in a moment.", "Попробуйте ещё раз через секунду."),
    ("The server has not confirmed this message yet.", "Сервер ещё не подтвердил это сообщение."),
    ("Click for your microphone, sound and settings", "Нажмите: микрофон, звук и настройки"),
    ("Copied.", "Скопировано."),
    ("ADMINS", "АДМИНЫ"),
    ("Turn microphone off", "Выключить микрофон"),
    ("Turn microphone on", "Включить микрофон"),
    ("Join a room first", "Сначала зайдите в комнату"),
    ("Turn sound off", "Выключить звук"),
    ("Turn sound on", "Включить звук"),
    ("Sound settings...", "Настройки звука..."),
    ("Microphone, speakers, sensitivity", "Микрофон, динамики, чувствительность"),
    ("Settings...", "Настройки..."),
    ("USER SETTINGS", "НАСТРОЙКИ ПОЛЬЗОВАТЕЛЯ"),
    ("Delete message?", "Удалить сообщение?"),
    ("“{0}” is removed for everyone in the room, also from the saved history.", "«{0}» исчезнет у всех в комнате и из сохранённой истории."),
    ("“{0}” is removed for everyone in the room. The moderation log records that you deleted it, without the text.", "«{0}» исчезнет у всех в комнате. В журнал модерации попадёт, что сообщение удалили вы, но без текста."),
    ("Everything, including deleting rooms and making admins.", "Всё, в том числе удалять комнаты и назначать админов."),
    ("Creates rooms, moderates people, deletes any message, gives the Moderator and User roles.", "Создаёт комнаты, модерирует, удаляет любые сообщения, выдаёт роли «Модератор» и «Пользователь»."),
    ("Moves, mutes, disconnects and bans users; deletes any message.", "Перемещает, глушит, отключает и банит пользователей; удаляет любые сообщения."),
    ("Creates rooms. An older role; pick a new one to replace it.", "Создаёт комнаты. Старая роль, выберите вместо неё новую."),
    ("Talks and writes where rooms allow; deletes own messages.", "Говорит и пишет, где разрешено; удаляет свои сообщения."),
    ("Copy text", "Копировать текст"),
    ("Delete message", "Удалить сообщение"),
    ("Pick a role for each person. The server keeps it for their computer and gives it back when they return.", "Выберите роль каждому. Сервер запомнит её для компьютера человека и вернёт, когда он зайдёт снова."),
    ("As an admin you can make people moderators or users. Only the owner makes admins.", "Как админ вы можете делать людей модераторами или пользователями. Админов назначает только владелец."),
    ("Only the owner and admins can change roles.", "Менять роли могут только владелец и админы."),
    ("Only the owner makes admins", "Админов назначает только владелец"),
    ("Only the owner changes an admin's role", "Роль админа меняет только владелец"),
    ("You cannot change your own role", "Свою роль менять нельзя"),
    ("Roles decide what people may do on this server. A name takes the colour of its role in the member list, the rooms and the chat.", "Роли определяют, что люди могут делать на сервере. Имя окрашивается в цвет роли в списке участников, в комнатах и в чате."),
    ("What {0} can do", "Что может роль «{0}»"),
    ("Admins act on users and moderators, never on other admins or the owner.", "Админы действуют на пользователей и модераторов, но не на других админов и владельца."),
    ("Moderators act on users only.", "Модераторы действуют только на пользователей."),
    ("PEOPLE WITH THIS ROLE · {0}", "С ЭТОЙ РОЛЬЮ · {0}"),
    ("This server sets roles with the two ticks on the People page.", "На этом сервере роли задаются двумя галочками на странице «Люди»."),
    ("Add people...", "Добавить людей..."),
    ("Now: {0}", "Сейчас: {0}"),
    ("Nobody has this role right now.", "Сейчас ни у кого нет этой роли."),
    ("Remove role", "Снять роль"),
    ("They become a user", "Человек станет пользователем"),
    ("Room manager is an older role. Give these people a new role.", "«Менеджер комнат» — старая роль. Выдайте этим людям новую."),
    ("Talk and write where rooms allow", "Говорить и писать, где разрешено"),
    ("Delete own messages", "Удалять свои сообщения"),
    ("Create rooms and subrooms", "Создавать комнаты и подкомнаты"),
    ("Enter rooms for managers", "Входить в комнаты для менеджеров"),
    ("Edit and delete rooms", "Изменять и удалять комнаты"),
    ("Move, mute and disconnect users", "Перемещать, глушить и отключать пользователей"),
    ("Ban and lift bans", "Банить и снимать баны"),
    ("Delete anyone's messages", "Удалять чужие сообщения"),
    ("Give roles", "Выдавать роли"),
];

#[cfg(test)]
mod tests {
    use super::*;

    fn placeholders(text: &str) -> Vec<&str> {
        let mut found: Vec<&str> = text
            .match_indices('{')
            .filter_map(|(i, _)| {
                let end = text[i..].find('}')?;
                Some(&text[i..=i + end])
            })
            .collect();
        found.sort_unstable();
        found
    }

    #[test]
    fn table_has_unique_keys_and_matching_placeholders() {
        let mut seen = std::collections::BTreeSet::new();
        for (en, ru) in RU {
            assert!(seen.insert(*en), "duplicate key {en:?}");
            assert!(!ru.is_empty(), "empty translation for {en:?}");
            assert_eq!(placeholders(en), placeholders(ru), "placeholders in {en:?}");
        }
    }

    /// Every literal passed to `tr`/`trf` in the client, and every string a
    /// `tr(match ...)` block returns, has a Russian line.
    #[test]
    fn every_interface_string_is_translated() {
        let mut missing = Vec::new();
        for source in [
            include_str!("main.rs"),
            include_str!("net.rs"),
            include_str!("net/transfer.rs"),
            include_str!("admin.rs"),
            include_str!("groups.rs"),
            include_str!("local_server.rs"),
        ] {
            for key in interface_strings(source) {
                if key.chars().any(char::is_alphabetic) && !russian().contains_key(key.as_str()) {
                    missing.push(key);
                }
            }
        }
        assert!(missing.is_empty(), "no Russian for: {missing:#?}");
    }

    /// Literals right after `tr(`/`trf(`, `=> "..."` arms inside
    /// `tr(match`, and titles given to `section` and `primary`, which
    /// translate them. A small scanner, so the test needs no regex crate.
    fn interface_strings(source: &str) -> Vec<String> {
        let mut out = Vec::new();
        for helper in ["section(ui, ", "primary(ui, "] {
            for (i, _) in source.match_indices(helper) {
                out.extend(literal(&source[i + helper.len()..]));
            }
        }
        let mut rest = source;
        while let Some(i) = rest.find("tr") {
            let before = rest[..i].chars().last();
            rest = &rest[i + 2..];
            if before.is_some_and(|c| c.is_alphanumeric() || c == '_') {
                continue;
            }
            let after = rest.strip_prefix('f').unwrap_or(rest);
            let Some(arg) = after.strip_prefix('(') else {
                continue;
            };
            let arg = arg.trim_start();
            if arg.starts_with('"') {
                out.extend(literal(arg));
            } else if let Some(body) = arg.strip_prefix("match ") {
                // The block ends at the first line that starts with `})`.
                let mut end = 0;
                for line in body.split_inclusive('\n') {
                    if line.trim_start().starts_with("})") {
                        break;
                    }
                    end += line.len();
                }
                let block = &body[..end];
                for (j, _) in block.match_indices("=> \"") {
                    out.extend(literal(&block[j + 3..]));
                }
            }
        }
        out
    }

    /// The string literal at the start of `text`, unescaped.
    fn literal(text: &str) -> Option<String> {
        let mut chars = text.strip_prefix('"')?.chars();
        let mut s = String::new();
        while let Some(c) = chars.next() {
            match c {
                '"' => return Some(s),
                '\\' => s.push(chars.next()?),
                c => s.push(c),
            }
        }
        None
    }

    #[test]
    fn scanner_finds_literals_and_match_arms() {
        let src = "x(tr(\"A\")); trf(\n \"B {0}\", &[&1]); tr(match k {\n 0 => \"C\",\n _ => \"D \\\"q\\\"\",\n })";
        assert_eq!(interface_strings(src), ["A", "B {0}", "C", "D \"q\""]);
        let helpers = "section(ui, \"Keys\"); primary(ui, \"Join\")";
        assert_eq!(interface_strings(helpers), ["Keys", "Join"]);
    }

    #[test]
    fn model_texts_are_translated() {
        let codes = [
            "wrong_password",
            "entry_restricted",
            "room_full",
            "missing_room",
            "permission_denied",
            "busy",
            "room_has_children",
            "invalid_parent",
            "room_limit",
            "name_already_used",
            "unknown_member",
            "storage_unavailable",
            "protected_room",
            "room_occupied",
            "identity_in_use",
            "role_limit",
            "invalid_request",
        ];
        for code in codes {
            let (t, h) = cv_ui_model::error_text(code);
            assert_ne!(translate(Lang::Ru, &t), t, "{code}");
            assert_ne!(translate(Lang::Ru, &h), h, "{code}");
        }
        let (_, h) = cv_ui_model::error_text("new_code");
        assert_ne!(translate(Lang::Ru, &h), h);
        use cv_ui_model::Role;
        for role in [
            Role::RoomManager,
            Role::Moderator,
            Role::RoomManagerModerator,
            Role::Owner,
        ] {
            let badge = role.badge().unwrap();
            assert_ne!(translate(Lang::Ru, badge), badge);
        }
        for blocker in [
            "You are already here",
            "Only room managers can enter",
            "The room is full",
        ] {
            assert_ne!(translate(Lang::Ru, blocker), blocker);
        }
    }

    #[test]
    fn fill_puts_arguments_in_once() {
        assert_eq!(
            fill("Moved {0} to {1}.", &[&"{1}", &"Team A"]),
            "Moved {1} to Team A."
        );
        assert_eq!(fill("{0}%", &[&50]), "50%");
        assert_eq!(fill("a {x} {5} {", &[&1]), "a {x} {5} {");
    }

    #[test]
    fn missing_lines_fall_back_to_english() {
        assert_eq!(translate(Lang::Ru, "Settings"), "Настройки");
        assert_eq!(translate(Lang::Ru, "No such line"), "No such line");
        assert_eq!(translate(Lang::En, "Settings"), "Settings");
    }

    #[test]
    fn kept_messages_follow_the_language() {
        let ru_error = fill(translate(Lang::Ru, "Could not connect: {0}"), &[&"timeout"]);
        let en_error = "Could not connect: timeout";
        let wrong = "Wrong server password. Ask the server owner for the current one.";
        let ru_wrong = translate(Lang::Ru, wrong);
        for lang in [Lang::En, Lang::Ru] {
            let want_error = if lang == Lang::Ru {
                ru_error.as_str()
            } else {
                en_error
            };
            let want_wrong = if lang == Lang::Ru { ru_wrong } else { wrong };
            assert_eq!(retranslate_in(lang, en_error), want_error);
            assert_eq!(retranslate_in(lang, &ru_error), want_error);
            assert_eq!(retranslate_in(lang, wrong), want_wrong);
            assert_eq!(retranslate_in(lang, ru_wrong), want_wrong);
            assert_eq!(retranslate_in(lang, "server said no"), "server said no");
        }
    }

    #[test]
    fn russian_plural_forms() {
        let forms: Vec<usize> = [1, 2, 4, 5, 11, 12, 14, 21, 22, 25, 101, 111, 112]
            .iter()
            .map(|n| russian_form(*n))
            .collect();
        assert_eq!(forms, [0, 1, 1, 2, 2, 2, 2, 0, 1, 2, 0, 2, 2]);
    }

    #[test]
    fn locale_codes() {
        assert_eq!(Lang::from_code("ru-RU"), Some(Lang::Ru));
        assert_eq!(Lang::from_code("ru_RU.UTF-8"), Some(Lang::Ru));
        assert_eq!(Lang::from_code("en-US"), Some(Lang::En));
        assert_eq!(Lang::from_code("de-DE"), None);
        assert_eq!(Lang::from_code("system"), None);
        for lang in [Lang::En, Lang::Ru] {
            assert_eq!(Lang::from_code(lang.code()), Some(lang));
        }
    }
}
