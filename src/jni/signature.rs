use smallvec::SmallVec;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum JavaType {
    Void,
    Boolean,
    Byte,
    Char,
    Short,
    Int,
    Long,
    Float,
    Double,
    Object,
}

fn parse_one(bytes: &[u8], at: &mut usize) -> JavaType {
    let kind = bytes.get(*at).copied().unwrap_or(b'V');
    *at += 1;
    match kind {
        b'Z' => JavaType::Boolean,
        b'B' => JavaType::Byte,
        b'C' => JavaType::Char,
        b'S' => JavaType::Short,
        b'I' => JavaType::Int,
        b'J' => JavaType::Long,
        b'F' => JavaType::Float,
        b'D' => JavaType::Double,
        b'L' => {
            while *at < bytes.len() && bytes[*at] != b';' {
                *at += 1;
            }
            *at += 1;
            JavaType::Object
        }
        b'[' => {
            parse_one(bytes, at);
            JavaType::Object
        }
        _ => JavaType::Void,
    }
}

pub const INLINE_ARGUMENTS: usize = 8;

pub type ArgumentTypes = SmallVec<[JavaType; INLINE_ARGUMENTS]>;

pub fn return_type(signature: &str) -> JavaType {
    let bytes = signature.as_bytes();
    let mut at = signature.find(')').map_or(bytes.len(), |close| close + 1);
    parse_one(bytes, &mut at)
}

pub fn parse_method(signature: &str) -> (ArgumentTypes, JavaType) {
    let bytes = signature.as_bytes();
    let mut at = 1;
    let mut args = ArgumentTypes::new();
    while at < bytes.len() && bytes[at] != b')' {
        args.push(parse_one(bytes, &mut at));
    }
    at += 1;
    (args, parse_one(bytes, &mut at))
}

pub fn parse_field(signature: &str) -> JavaType {
    parse_one(signature.as_bytes(), &mut 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn method_with_objects_arrays_and_primitives() {
        let (args, ret) = parse_method("(Ljava/lang/String;[IJZ[[Ljava/lang/Object;F)Ljava/util/List;");
        use JavaType::*;
        assert_eq!(args.as_slice(), [Object, Object, Long, Boolean, Object, Float]);
        assert_eq!(ret, Object);
        let (none, ret) = parse_method("()V");
        assert!(none.is_empty());
        assert_eq!(ret, Void);
        assert_eq!(return_type("(IJ)Ljava/lang/String;"), Object);
        assert_eq!(return_type("(I)V"), Void);
    }
}
